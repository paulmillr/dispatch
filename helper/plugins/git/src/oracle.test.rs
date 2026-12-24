use crate::*;

/// Each case's expected complete value was encoded by the original Swift readers, not this implementation.
#[test]
fn swift_readers_are_the_oracle() {
    let bytes = include_bytes!("../fixtures/oracle.cases");
    let mut at = 0;
    fn line<'a>(bytes: &'a [u8], at: &mut usize) -> &'a str {
        let end = *at + bytes[*at..].iter().position(|b| *b == b'\n').unwrap();
        let text = std::str::from_utf8(&bytes[*at..end]).unwrap();
        *at = end + 1;
        text
    }
    fn take<'a>(bytes: &'a [u8], at: &mut usize, count: usize) -> &'a [u8] {
        let out = &bytes[*at..*at + count];
        *at += count + 1;
        out
    }
    for _ in 0.. {
        if at == bytes.len() { break }
        let head: Vec<_> = line(bytes, &mut at).split(' ').collect();
        let name = head[0];
        let item = GitItem::decode(take(bytes, &mut at, head[1].parse().unwrap())).unwrap();
        let mut results = Vec::new();
        for _ in 0..head[2].parse().unwrap() {
            let fields: Vec<_> = line(bytes, &mut at).split(' ').collect();
            results.push(GitResult { status: fields[0].parse().unwrap(), truncated: fields[1] == "1",
                output: std::str::from_utf8(take(bytes, &mut at, fields[2].parse().unwrap())).unwrap().into() });
        }
        let mut expected = Vec::new();
        for _ in 0..head[3].parse().unwrap() {
            let count = line(bytes, &mut at).parse().unwrap();
            expected.push(GitState::decode(take(bytes, &mut at, count)).unwrap());
        }
        let actual = if name.starts_with("diff-") {
            parse::diffs(&results[0].output, results[0].truncated).into_iter().map(GitState::Diff).collect()
        } else if name == "signatures" {
            let commits = parse::signatures(&results[0].output).into_iter().map(|(hash, signature)| messages::api::GitLogCommit { hash, signature: Some(signature), ..Default::default() }).collect();
            vec![GitState::Page(messages::api::GitLogPage { commits, truncated: false })]
        } else {
            vec![parse::value(&item, &results)]
        };
        assert_eq!(actual, expected, "{name}");
    }
}
