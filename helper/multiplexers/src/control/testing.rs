use crate::testing::fixture;

/// Complete native root/foreground observations, decoded through the original job codec.
pub fn foreground(name: &str) -> Vec<(helper::api::Process, Vec<u8>, Vec<helper::api::Process>)> {
    use helper::{api::Process, wire::body};
    let processes: Vec<_> = fixture(&format!("{name}-processes"))
        .iter()
        .map(|(_, _, bytes)| Process::read(&body::decode_plain(bytes).unwrap()).unwrap())
        .collect();
    fixture(&format!("{name}-foreground"))
        .into_iter()
        .map(|(_, _, bytes)| {
            let value = body::decode_plain(&bytes).unwrap();
            let members: Vec<_> = value
                .get("processes")
                .unwrap()
                .array()
                .unwrap()
                .map(|value| Process::read(value).unwrap())
                .collect();
            let group = value.get("group").unwrap().signed().unwrap() as u32;
            let root = processes
                .iter()
                .find(|root| root.pid == group)
                .unwrap()
                .clone();
            (root, bytes, members)
        })
        .collect()
}

/// Actual native write arguments and returned bytes, including short writes.
pub fn writes() -> Vec<(usize, Vec<u8>)> {
    fixture("native-input")
        .chunks_exact(2)
        .map(|pair| {
            let args = helper::wire::body::decode_plain(&pair[0].2).unwrap();
            (
                args.get("length").unwrap().unsigned().unwrap() as usize,
                pair[1].2.clone(),
            )
        })
        .collect()
}
