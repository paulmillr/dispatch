use crate::sync::{Drops, Operation};
use crate::term::{Config, Term};

/// Upstream Ghostty's drag and drop cases (kitty/dnd_test.zig, its expected bytes): a conversation of program
/// commands (`OSC 72`, fed) and the viewer's drags (`drag`, `drop`, `leave`), each step's bytes for the program and the
/// drop target the meta then shows.
#[test]
fn drops_go_as_upstreams() {
    enum Step<'a> {
        Feed(&'a str),
        Drag((u32, u32), (i32, i32), u8, &'a [&'a str]),
        Drop((u32, u32), (i32, i32), u8, &'a [(&'a str, &'a str)]),
        Leave,
    }
    use Step::*;
    let osc = |body: &str| format!("\x1b]72;{body}\x1b\\");
    let run = |steps: &[Step]| -> Vec<(String, Option<Drops>)> {
        let mut term = Term::new(Config::default());
        steps.iter().map(|step| {
            let out = match step {
                Feed(body) => term.feed(osc(body).as_bytes()),
                Drag(cell, pixel, operations, mimes) => term.drag(*cell, *pixel, *operations, mimes),
                Drop(cell, pixel, operations, items) => term.drop(*cell, *pixel, *operations, items.iter().map(|(mime, data)| (mime.to_string(), data.as_bytes().to_vec())).collect()),
                Leave => term.leave(),
            };
            (String::from_utf8(out).unwrap(), term.meta.drops.clone())
        }).collect()
    };
    let drops = |mimes: &[&str], answer: Option<(Operation, &[&str])>| Some(Drops {
        mimes: mimes.iter().map(|mime| mime.to_string()).collect(),
        answer: answer.map(|(operation, mimes)| (operation, mimes.iter().map(|mime| mime.to_string()).collect())),
    });
    let none: Option<Drops> = None;
    let cases: Vec<(Vec<Step>, Vec<(String, Option<Drops>)>)> = vec![
        // Query (with the client's id); register, re-register, unregister.
        (vec![Feed("t=q"), Feed("t=q:i=5")], vec![(osc("t=q"), none.clone()), (osc("t=q:i=5"), none.clone())]),
        (vec![Feed("t=a;text/plain text/uri-list"), Feed("t=a;image/png"), Feed("t=A")],
            vec![(String::new(), drops(&["text/plain", "text/uri-list"], None)), (String::new(), drops(&["image/png"], None)), (String::new(), none.clone())]),
        // Moves carry the position, operations, the types (each with a space after it) and the registration's id.
        (vec![Feed("t=a;text/plain"), Drag((5, 3), (100, 60), 1, &["text/plain", "text/uri-list"])],
            vec![(String::new(), drops(&["text/plain"], None)), (osc("t=m:x=5:y=3:X=100:Y=60:o=1:m=0;text/plain text/uri-list "), drops(&["text/plain"], None))]),
        (vec![Feed("t=a:i=7"), Drag((1, 2), (8, 16), 3, &["text/plain"]), Leave, Leave],
            vec![(String::new(), drops(&[], None)), (osc("t=m:x=1:y=2:X=8:Y=16:o=3:i=7:m=0;text/plain "), drops(&[], None)),
                 (osc("t=m:x=-1:y=-1:i=7"), drops(&[], None)), (String::new(), drops(&[], None))]),
        // The program's answer, whole once its last chunk came.
        (vec![Feed("t=a"), Feed("t=m:o=1;text/plain"), Feed("t=m:o=0"), Feed("t=m:o=2:m=1;text/pl"), Feed("t=m:m=1;ain text"), Feed("t=m:m=0;/html")],
            vec![(String::new(), drops(&[], None)), (String::new(), drops(&[], Some((Operation::Copy, &["text/plain"])))), (String::new(), drops(&[], Some((Operation::None, &[])))),
                 (String::new(), drops(&[], None)), (String::new(), drops(&[], None)), (String::new(), drops(&[], Some((Operation::Move, &["text/plain", "text/html"]))))]),
        // A drop, its data served (base64, then an empty message), out of bounds, the conclusion freeing it.
        (vec![Feed("t=a;text/plain text/uri-list"), Drop((4, 2), (40, 20), 1, &[("text/uri-list", "file:///tmp/a.txt\r\n"), ("text/plain", "hello")]),
              Feed("t=r:x=2"), Feed("t=r:x=3"), Feed("t=r:o=1"), Feed("t=r:x=1")],
            vec![(String::new(), drops(&["text/plain", "text/uri-list"], None)), (osc("t=M:x=4:y=2:X=40:Y=20:o=1:m=0;text/uri-list text/plain "), drops(&["text/plain", "text/uri-list"], None)),
                 (osc("t=r:x=2:m=0;aGVsbG8=") + &osc("t=r:x=2"), drops(&["text/plain", "text/uri-list"], None)),
                 (osc("t=R:x=3:m=0;ENOENT:drop data request index out of bounds"), drops(&["text/plain", "text/uri-list"], None)),
                 (String::new(), drops(&["text/plain", "text/uri-list"], None)), (osc("t=R:x=1:m=0;ENOENT:no drop data available"), drops(&["text/plain", "text/uri-list"], None))]),
        // An empty item is one end-of-data message; a leave after a drop keeps the data; a new drag drops it.
        (vec![Feed("t=a"), Drop((0, 0), (0, 0), 1, &[("text/plain", "")]), Feed("t=r:x=1"), Drop((0, 0), (0, 0), 1, &[("text/plain", "x")]), Leave, Feed("t=r:x=1"),
              Drag((0, 0), (0, 0), 1, &["text/plain"]), Feed("t=r:x=1")],
            vec![(String::new(), drops(&[], None)), (osc("t=M:x=0:y=0:X=0:Y=0:o=1:m=0;text/plain "), drops(&[], None)), (osc("t=r:x=1"), drops(&[], None)),
                 (osc("t=M:x=0:y=0:X=0:Y=0:o=1:m=0;text/plain "), drops(&[], None)), (String::new(), drops(&[], None)), (osc("t=r:x=1:m=0;eA==") + &osc("t=r:x=1"), drops(&[], None)),
                 (osc("t=m:x=0:y=0:X=0:Y=0:o=1:m=0;text/plain "), drops(&[], None)), (osc("t=R:x=1:m=0;ENOENT:no drop data available"), drops(&[], None))]),
        // Remote transfers and drags out refused; offers switched on and off, malformed metadata, no type: nothing.
        (vec![Feed("t=a"), Feed("t=r:x=1:y=2"), Feed("t=r:Y=2:x=1"), Feed("t=o:x=1"), Feed("t=o:o=3;text/plain"), Feed("t=P:x=-1:i=9"), Feed("t=a:zz=1"), Feed("x=1")],
            vec![(String::new(), drops(&[], None)), (osc("t=R:x=1:y=2:m=0;EINVAL:remote drop data is not supported"), drops(&[], None)),
                 (osc("t=R:x=1:Y=2:m=0;EINVAL:remote drop data is not supported"), drops(&[], None)), (String::new(), drops(&[], None)),
                 (osc("t=E:m=0;EPERM:drag out is not supported by this terminal"), drops(&[], None)),
                 (osc("t=E:i=9:m=0;EPERM:drag out is not supported by this terminal"), drops(&[], None)), (String::new(), drops(&[], None)), (String::new(), drops(&[], None))]),
        // A chunked registration takes its first chunk's metadata; a query after it works again.
        (vec![Feed("t=a:i=4:m=1;text/pla"), Feed("t=q:m=0;in"), Feed("t=q"), Drag((0, 0), (0, 0), 1, &[])],
            vec![(String::new(), drops(&["text/pla"], None)), (String::new(), drops(&["text/plain"], None)), (osc("t=q"), drops(&["text/plain"], None)),
                 (osc("t=m:x=0:y=0:X=0:Y=0:o=1:i=4"), drops(&["text/plain"], None))]),
    ];
    let (got, want): (Vec<_>, Vec<_>) = cases.into_iter().map(|(steps, want)| (run(&steps), want)).unzip();
    assert_eq!(got, want);
}
