use super::*;
use captures::trace::Record;

/// A herdr server started by the client typed in a pane is that client's child until the client ends (a release ends
/// it): the server then belongs to launchd, the same server. A reconnect checked it in between in SSHHerdr
/// testDisablingHelperRetainsHerdrRecovery (remote reactor 73382, section
/// native/herdr/1/auth/api/5): the server's two samples said parent 73393, then 1, the endpoint was called changed, the
/// source revoked, and the app never showed herdr. These rows are that check's, with its values.
#[test]
fn a_server_whose_client_ended_between_its_samples_is_the_same_server() {
    let (path, section) = (PathBuf::from("/tmp/hs-06064412/herdr.sock"), "native/herdr/1/auth/api/5");
    let server = api::SshProcess { pid: 73394, executable: "/opt/homebrew/bin/herdr".into(), seconds: 1793964253, microseconds: 603273 };
    let stat = value::map(vec![("socket", value::boolean(true)), ("device", value::unsigned(16777229)), ("inode", value::unsigned(8878241)), ("uid", value::unsigned(501))]).encoded();
    let sample = |parent| crate::process::encode(&crate::process::Snapshot { process: server.clone(), tty: 268435460, group: 73394, foreground: 73393, parent, uid: 501 });
    let socket = || (value::bytes(path.as_os_str().as_encoded_bytes()).encoded(), stat.clone());
    let pid = value::unsigned(73394).encoded();
    let rows = [
        ("socket", socket()),
        ("process", (pid.clone(), sample(73393))),
        ("arguments", (server.encoded(), value::list(vec![value::text("/tmp/dt-journal/checkout/build/test-tools/bin/herdr"), value::text("server")]).encoded())),
        ("process", (pid, sample(1))),
        ("uid", (value::null().encoded(), value::unsigned(501).encoded())),
        ("socket", socket()),
    ];
    let tape = Tape::replay(rows.into_iter().enumerate().map(|(sequence, (op, (args, output)))| (0, Record {
        section: section.into(), clock: 0, op: op.into(), args, sequence: sequence as u64, output, error: None,
    })).collect());
    tape.pass(0);
    let endpoint = Endpoint::verify(&tape, section, &path, Path::new("/tmp/dt-journal/checkout/build/test-tools/bin/herdr"), &server, (16777229, 8878241, 501), None);
    assert_eq!(endpoint.map(|endpoint| endpoint.server).map_err(|error| error.to_string()), Ok(server));
    assert_eq!(tape.finish().map_err(|error| error.to_string()), Ok(()));
}
