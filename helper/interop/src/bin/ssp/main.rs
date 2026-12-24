//! A mosh client and server on Dispatch's protocol (ssp) and terminal (term) crates, one binary for both roles: as
//! mosh-server (`mosh --server=PATH`) when its first argument is `new`, which mosh-server(1) requires, else as
//! mosh-client (`mosh --client=PATH`).

macro_rules! record {
    ($capture:expr, $method:ident($($arg:expr),* $(,)?)) => {{
        #[cfg(feature = "capture")]
        if let Some(capture) = &$capture { capture.$method($($arg),*)?; }
    }};
}

use dispatch_protocol_interop::client;
mod server;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(feature = "capture")]
    if let [action, path] = &args[..] {
        if action == "--capture-replay" || action == "--capture-inspect" {
            let result = std::fs::File::open(path).and_then(|file| {
                if action == "--capture-replay" {
                    captures::mosh::replay(file, 64 << 20, dispatch_protocol_interop::screen::Screen::client)
                        .map(|report| println!("{report:?}"))
                } else {
                    captures::mosh::inspect(file, 64 << 20, std::io::stdout().lock())
                }
            });
            return match result { Ok(()) => ExitCode::SUCCESS, Err(e) => { eprintln!("ssp: {e}"); ExitCode::FAILURE } };
        }
    }
    let result = if args.first().is_some_and(|a| a == "new") { server::main(&args).map(|()| ExitCode::SUCCESS) } else { client::main(&args) };
    result.unwrap_or_else(|e| (eprintln!("ssp: {e}"), ExitCode::FAILURE).1)
}
