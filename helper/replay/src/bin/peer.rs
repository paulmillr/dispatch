//! `replay-peer CASE START [--fixture-io SOCKET ROOT]`: the app's START-th helper start (from 0) of the recorded case in
//! folder CASE, served on standard input and output as `dispatch-helper local` serves its app (helper/replay peer.rs),
//! the recorded fixture I/O asked of the app's fixture at SOCKET (the helper's `--fixture-io`). A divergence ends it
//! naming the recorded frame it expected; the app's link then ends lost.
use dispatch_protocol_replay::peer;
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (case, start, fixture) = match &args[..] {
        [case, start] => (case, start, None),
        [case, start, flag, socket, root] if flag == "--fixture-io" => (case, start, Some((Path::new(socket), Path::new(root)))),
        _ => { eprintln!("usage: replay-peer CASE START [--fixture-io SOCKET ROOT]"); std::process::exit(2) }
    };
    let Ok(start) = start.parse() else { eprintln!("replay-peer: START is a number"); std::process::exit(2) };
    if let Err(error) = peer::serve(Path::new(case), start, fixture, std::io::stdin(), std::io::stdout().lock()) {
        eprintln!("replay-peer: {}: {error}", Path::new(case).display());
        std::process::exit(1);
    }
}
