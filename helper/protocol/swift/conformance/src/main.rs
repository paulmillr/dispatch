//! The link test (link.rs) against the Swift LinkTestee: envelopes both ways. `link TESTEE WORK`: exits 1 on any
//! disagreement.

mod link;

use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, command, testee, work] = &args[..] else { panic!("usage: conformance link LINK_TESTEE WORK") };
    assert_eq!(command, "link", "usage: conformance link LINK_TESTEE WORK");
    std::fs::create_dir_all(work).unwrap();
    let (report, ok) = link::run(Path::new(testee), Path::new(work)).unwrap_or_else(|e| panic!("{e}"));
    print!("{report}");
    std::process::exit(if ok { 0 } else { 1 });
}
