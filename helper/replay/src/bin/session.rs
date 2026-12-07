use dispatch_protocol_replay::{engine::{Engine,Worker},net::Flow,oracle::Oracle,scenario::{self,Scenario},source::Files};
use std::{fs,io,path::{Path,PathBuf},time::{Duration,Instant}};

fn option<'a>(args: &'a [String], key: &str) -> Option<&'a str> { args.windows(2).find(|pair|pair[0]==key).map(|pair|pair[1].as_str()) }
fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len()==2 && matches!(args[0].as_str(),"records"|"summary") {
        return dispatch_protocol_replay::records::inspect(fs::File::open(&args[1])?,64 << 20,if args[0]=="records" { dispatch_protocol_replay::records::View::Records } else { dispatch_protocol_replay::records::View::Summary },io::stdout().lock())
    }
    if args.len()==2 && args[0]=="inspect" { return captures::inspect(fs::File::open(&args[1])?,64 << 20,io::stdout().lock()) }
    if args.len()==2 && args[0]=="value" {
        return Err(io::Error::new(io::ErrorKind::Unsupported,"plain legacy values are not current codegen records; use typed capture inspect"));
    }
    if args.len()<3 { return Err(io::Error::other("record|replay|profile WORKER ROOT [--capture FILE] [--profiles BED --profile NAME] [--apply]")) }
    let root = PathBuf::from(&args[2]);
    let root = if root.is_absolute() { root } else { std::env::current_dir()?.join(root) };
    if !args.iter().any(|s|s=="--apply") { println!("{} a real two-helper session under {}",args[0],root.display()); return Ok(()) }
    let worker = fs::canonicalize(&args[1])?;
    // Before any helper/writer threads: every cache and account setting belongs to this fixture.
    unsafe { std::env::set_var("HOME",root.join("parent-home")); }
    if args[0]=="record" {
        if root.exists() { return Err(io::Error::other("recording destination already exists")) }
        for path in ["project","child-home","parent-home","scratch"] { fs::create_dir_all(root.join(path))?; }
        fs::write(root.join("project/readme"),scenario::FILE)?;
        let mut child = std::process::Command::new("git").args(["-c","init.defaultBranch=main","init","--quiet"]).arg(root.join("project")).spawn()?;
        eprintln!("owned fixture git pid={}",child.id());
        let status = child.wait()?;
        if !status.success() { return Err(io::Error::other("fixture git init failed")) }
        return record(&worker,&root)
    }
    let profile = args[0]=="profile";
    if !profile && args[0]!="replay" { return Err(io::Error::other("unknown replay command")) }
    let flow = if profile {
        let path = option(&args,"--profiles").ok_or_else(||io::Error::other("profile needs --profiles BED"))?;
        let name = option(&args,"--profile").ok_or_else(||io::Error::other("profile needs --profile NAME"))?;
        dispatch_protocol_replay::profile::read(&fs::read(path)?,name)?
    } else { [Flow::default();2] };
    let path = option(&args,"--capture").map_or_else(||root.join("session.rpl.zst"),PathBuf::from);
    replay(&worker,&root,&path,flow,profile)
}

fn record(worker: &Path, root: &Path) -> io::Result<()> {
    let worker = Worker::start(worker,root,None,"source",false)?;
    let tape = helper::tape::Tape::record();
    let files = Files::record(tape.clone());
    let mut engine = Engine::new(worker,[Flow::default();2],1,Some(&root.join("session.rpl.zst")),files)?;
    engine.step(0,Vec::new())?;
    let (start,mut scenario) = (Instant::now(),Scenario::new(root));
    let result = (|| {
        for _ in 0.. {
            let now = u64::try_from(start.elapsed().as_millis()).unwrap();
            if now>=30_000 { return scenario.finish() }
            let output = engine.step(now,scenario.input(now))?;
            scenario.observe(now,&output)?;
            if now>=6000 && scenario.done.is_some_and(|at|now>=at+100) { break }
            if [engine.deadline(),scenario.deadline(now)].into_iter().flatten().all(|at|at>now) { std::thread::sleep(Duration::from_millis(1)); }
        }
        scenario.finish()
    })();
    println!("source: {} whole calls, {} history pages, {} numbered rows, packets {:?}",scenario.answers.len(),scenario.pages.len(),scenario.rows.len(),engine.net.counts);
    let ended = engine.end().and_then(|()| tape.save(&root.join("parent-files.rpl.zst")));
    result.and(ended)?;
    for (name,(start,end)) in scenario.milestones { println!("view {name}: {} ms",end-start); }
    Ok(())
}

fn replay(worker: &Path, root: &Path, path: &Path, flow: [Flow;2], profile: bool) -> io::Result<()> {
    let mut oracle = Oracle::read(path)?;
    let source = fs::read_dir(root)?.map(|e|e.map(|e|e.path())).collect::<io::Result<Vec<_>>>()?.into_iter()
        .find(|p|p.file_name().unwrap().as_encoded_bytes().starts_with(b"system-")).ok_or_else(||io::Error::other("missing System companion"))?;
    let prefix = if profile { "profile" } else { "replay" };
    let number = (0..).find(|i|!root.join(format!("{prefix}-{i}.stderr")).exists()).unwrap();
    let label = format!("{prefix}-{number}");
    let cache = root.join("parent-home/.dispatch/cache");
    if cache.exists() { fs::rename(cache,root.join(format!("{label}.cache-before")))?; }
    let original = root.join("project/readme");
    if original.exists() {
        let saved = root.join("source-file-before-replay");
        if saved.exists() { return Err(io::Error::other("saved source file already exists")) }
        fs::rename(original,saved)?;
    }
    let worker = Worker::start(worker,root,Some(&source),&label,profile)?;
    let files = Files::replay(helper::tape::read(&root.join("parent-files.rpl.zst"))?,&root.join(format!("{label}.parent-files")),profile)?;
    let mut engine = Engine::new(worker,flow,1,Some(&root.join(format!("{label}.rpl.zst"))),files)?;
    let start = Instant::now();
    if profile {
        let mut scenario = Scenario::new(root);
        let output = engine.step(0,Vec::new())?;
        oracle.observe(0,&output,&engine.received,&engine.sent)?;
        let mut now = 0;
        for _ in 0.. {
            let input = scenario.input(now);
            oracle.input(now,&input)?;
            let output = engine.step(now,input)?;
            oracle.observe(now,&output,&engine.received,&engine.sent)?;
            scenario.observe(now,&output)?;
            let end = oracle.end.max(scenario.issued.values().max().copied().unwrap_or(0).saturating_add(oracle.end.saturating_sub(oracle.last)));
            if scenario.done.is_some() && now>=end { break }
            if now>=60_000 { return Err(io::Error::new(io::ErrorKind::TimedOut,"profile exceeded60000 virtual milliseconds")) }
            let next = [engine.deadline(),scenario.deadline(now),Some(end)].into_iter().flatten().min().unwrap();
            now = next.max(now+1);
        }
        scenario.finish()?;
        for (name,(start,end)) in &scenario.milestones { println!("view {name}: {} ms",end-start); }
        println!("profile: {} whole calls, {} immutable pages, {} numbered rows, packets {:?}",scenario.answers.len(),scenario.pages.len(),scenario.rows.len(),engine.net.counts);
    } else {
        let ticks = std::mem::take(&mut oracle.ticks);
        for tick in ticks {
            oracle.input(tick.now,&tick.input)?;
            let output = engine.step(tick.now,tick.input)?;
            Oracle::frames(&tick.hosts,&engine.sent,"child",tick.now)?;
            Oracle::frames(&tick.output,&output,"app",tick.now)?;
            oracle.observe(tick.now,&output,&engine.received,&engine.sent)?;
            Oracle::packets(&tick.packets,&engine.packets,tick.now)?;
        }
    }
    oracle.finish()?;
    engine.end()?;
    oracle.report()?;
    println!("certified {label} in {:?}",start.elapsed());
    if !profile { println!("{{\"status\":\"same\",\"udp_replayed\":true,\"boundaries\":[\"app\",\"child\",\"datagrams\",\"System\",\"files\"]}}"); }
    Ok(())
}
