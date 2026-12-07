#[cfg(feature = "local")]
use helper::surface::{Class, Peer, Reactor};
#[cfg(feature = "local")]
use dispatch_protocol_replay::ipc::Message;
use std::io;

/// This worker is not the build the capture replays on (case::linked): a tool error, neither the capture's refusal nor
/// a difference.
#[derive(Debug)]
struct WrongBuild(&'static str);
impl std::fmt::Display for WrongBuild { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str(self.0) } }
impl std::error::Error for WrongBuild {}

fn main() -> std::process::ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--case") {
        return match case() {
            Ok(())=>std::process::ExitCode::SUCCESS,
            Err(error)=>{
                let status = if error.get_ref().is_some_and(|inner|inner.is::<WrongBuild>()) { "wrong build" }
                    else if matches!(error.kind(),io::ErrorKind::Unsupported|io::ErrorKind::InvalidInput) { "not replayable" } else { "diverged" };
                let reason = error.to_string();
                let value = codegen::json::Json::Object(vec![("status".into(),codegen::json::Json::Text(status.into())),("reason".into(),codegen::json::Json::Text(reason))]);
                println!("{}",value.write());
                eprintln!("helper replay: {error}");std::process::ExitCode::FAILURE
            },
        }
    }
    #[cfg(feature = "local")]
    if std::env::args().nth(1).as_deref() != Some("--worker") {
        return helper::cli::main(helper::ssh::Provider::default());
    }
    #[cfg(feature = "local")]
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => { eprintln!("replay worker: {error}"); std::process::ExitCode::FAILURE }
    }
    #[cfg(not(feature = "local"))]
    { eprintln!("parent replay worker needs --case REACTOR FILES|- SCRATCH"); std::process::ExitCode::FAILURE }
}

fn case() -> io::Result<()> {
    let args = std::env::args_os().skip(2).collect::<Vec<_>>();
    if args.len()!=3 && !(args.len()==5 && args[3]=="--carrier") { return Err(io::Error::other("--case REACTOR FILES|- SCRATCH [--carrier ssh|udp|mosh]")) }
    let selected=args.get(4).map(|v|v.to_str().ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,"carrier is not UTF-8")))
        .transpose()?.map(str::to_owned).or_else(||std::env::var("DISPATCH_REPLAY_CARRIER").ok());
    let carrier=selected.as_deref().map(dispatch_protocol_replay::carrier::Carrier::parse).transpose()?;
    let capture = dispatch_protocol_replay::case::Capture::read(std::fs::File::open(&args[0])?)?;
    let linked = dispatch_protocol_replay::case::linked(&capture);
    // The iPhone's linked helper has no local processes: run its actual build, not the host's native parts with
    // missing I/O.
    #[cfg(feature = "local")]
    if linked {
        use std::os::unix::process::CommandExt;
        return Err(std::process::Command::new(std::env::current_exe()?.with_file_name("replay-parent-worker"))
            .arg("--case").args(&args).exec());
    }
    // Another build runs other parts (the non-local files part, no SSH key inspection): its refusals and differences
    // would read as the capture's (a whole corpus "not replayable"). A build error, never a skip.
    #[cfg(not(feature = "local"))]
    if !linked || cfg!(not(feature = "parent")) {
        return Err(io::Error::other(WrongBuild(if linked { "this replay-worker is not the parent build (features parent): a linked helper's capture replays on it" }
            else { "this replay-worker is not the local build (features local): a local helper's capture replays on it" })))
    }
    let files = (args[1] != "-").then(|| std::path::Path::new(&args[1]));
    let (passes,inputs,outputs,udp) = dispatch_protocol_replay::case::replay_on(capture,files,args[2].as_ref(),carrier)?;
    let udp = udp.map_or("null",|udp| if udp { "true" } else { "false" });
    let proof=carrier.map_or(String::new(),|c|format!(",\"carrier\":\"{}\",\"proof\":\"{}\"",c.name(),if matches!(c,dispatch_protocol_replay::carrier::Carrier::Udp){"harness-link-ingress-only"}else{"harness-link-duplex"}));
    println!("{{\"status\":\"passed\",\"passes\":{passes},\"inputs\":{inputs},\"outputs\":{outputs},\"udp_replayed\":{udp}{proof}}}");
    Ok(())
}

#[cfg(feature = "local")]
fn run() -> io::Result<()> {
    use dispatch_protocol_replay::source::Files;
    // A recording's tape is saved where the harness asked, once the files part finished.
    let (files, saved) = if let Some(path) = std::env::var_os("DISPATCH_REPLAY_FILES") {
        let scratch = std::env::var_os("DISPATCH_REPLAY_FILES_SCRATCH").ok_or_else(|| io::Error::other("file replay needs a scratch directory"))?;
        (Files::replay(helper::tape::read(path.as_ref())?, scratch.as_ref(), std::env::var_os("DISPATCH_REPLAY_FILES_MODEL").is_some_and(|s| s == "1"))?, None)
    } else {
        let path = std::env::var_os("DISPATCH_CAPTURE_FILES").ok_or_else(|| io::Error::other("worker needs file recording or replay"))?;
        let tape = helper::tape::Tape::record();
        (Files::record(tape.clone()), Some((tape, path)))
    };
    let mut reactor = Reactor::new(helper::parts::all_with(helper::ssh::Provider::default(), Peer::Udp, std::sync::Arc::new(files.clone()))?, Peer::Udp);
    reactor.clock(0);
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    for _ in 0.. {
        let message = Message::read(&mut input)?;
        let timing = reactor.network(message.rto,None);
        let next = reactor.clock(message.time);
        let items = if message.stop {
            reactor.end(message.time)
        } else {
            let fds = reactor.descriptors().into_iter().map(|(fd,read,write)|Ok((fd.host()?,read,write))).collect::<io::Result<Vec<_>>>()?;
            let ready = helper::io::wait_on(&fds, Some(0));
            reactor.step(message.time, message.items, &ready, |class| message.room[Class::ALL.iter().position(|c| *c == class).unwrap()])?
        };
        let next = [next, reactor.clock(message.time), reactor.deadline(message.time)].into_iter().flatten().min();
        Message { time: next.unwrap_or(u64::MAX), stop: message.stop, room: [0; 5], rto: None, low: timing.factor() > 1, items }.write(&mut output)?;
        if message.stop { reactor.finish()?; break }
    }
    drop(reactor);
    files.finish()?;
    saved.map_or(Ok(()), |(tape, path)| tape.save(path.as_ref()))
}
