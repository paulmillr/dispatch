//! Typed launch registration shared by native startup and the current helper CLI.
/// Programs typed in a helper shell run through `launch <key>`; the helper invoked under such a name is that launch.
pub const TYPED: [(&str, &str); 5] = [
    ("agy", "agy"),
    ("claude", "claude"),
    ("codex", "codex"),
    ("pi", "pi"),
    ("herdr", "herdr"),
];

/// The programs typed in the shells of a helper serving the app (not `remote`) or a remote host: claude only in a remote
/// host's, as the Mac's own shells already get claude's setup from the app.
pub fn typed(remote: bool) -> impl Iterator<Item = (&'static str, &'static str)> {
    TYPED
        .into_iter()
        .filter(move |(program, _)| remote || *program != "claude")
}

pub(crate) type Programs = std::collections::BTreeSet<&'static str>;

pub(crate) fn programs(account: crate::value::View<'_>) -> std::io::Result<Programs> {
    use std::io::ErrorKind::InvalidData;
    let Some(programs) = account.get("programs") else {
        return Ok(["claude", "codex", "pi", "herdr"].into_iter().collect());
    };
    programs
        .array()
        .ok_or(InvalidData)?
        .map(|program| {
            let key = program.string().ok_or(InvalidData)?;
            TYPED
                .iter()
                .find(|(_, candidate)| key == *candidate)
                .map(|(_, key)| *key)
                .ok_or_else(|| InvalidData.into())
        })
        .collect()
}
