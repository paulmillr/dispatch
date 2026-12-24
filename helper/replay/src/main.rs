use dispatch_protocol_replay::records::{self,View};
use std::{fs::File,io};

fn main() -> io::Result<()> {
    let args=std::env::args().skip(1).collect::<Vec<_>>();
    let usage=||io::Error::new(io::ErrorKind::InvalidInput,"records|summary|index|inspect FILE; window FILE START_NS END_NS [PREVIEW_BYTES]; journal CASE");
    if args.len()<2 { return Err(usage()) }
    // A recorded case's app journal (its rows in its app links, peer.rs): one line, its links in order.
    if args[0]=="journal" && args.len()==2 {
        let links=dispatch_protocol_replay::peer::journal(std::path::Path::new(&args[1]))?.into_iter()
            .map(|(path,rows,finish)|format!("{{\"name\":{:?},\"rows\":{rows},\"finish\":{finish}}}",path.file_name().unwrap_or_default().to_string_lossy())).collect::<Vec<_>>();
        println!("{{\"type\":\"journal\",\"links\":[{}]}}",links.join(","));
        return Ok(());
    }
    let view=match args[0].as_str() {
        "records" if args.len()==2=>View::Records,
        "summary" if args.len()==2=>View::Summary,
        "index" if args.len()==2=>View::Index,
        "inspect" if args.len()==2=>return captures::inspect(File::open(&args[1])?,captures::LIMIT,io::stdout().lock()),
        "window" if (4..=5).contains(&args.len())=>{
            let start=args[2].parse().map_err(|_|usage())?;
            let end=args[3].parse().map_err(|_|usage())?;
            let bytes=args.get(4).map_or(Ok(128),|v|v.parse()).map_err(|_|usage())?;
            if start>end || bytes>65536 { return Err(usage()) }
            View::Window { start,end,bytes }
        },
        _=>return Err(usage()),
    };
    records::inspect(File::open(&args[1])?,captures::LIMIT,view,io::stdout().lock())
}
