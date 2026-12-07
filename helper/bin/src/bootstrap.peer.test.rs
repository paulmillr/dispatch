use super::*;
use crate::ssh::{Exit, OpenSsh};
use std::time::Duration;

#[test]
fn only_the_started_udp_helper_resolves_its_ssh_peer() {
    if isolation::isolated() { return; }
    let root = isolation::sockets().join("bootstrap-peer");
    std::fs::create_dir(&root).unwrap();
    let ssh = root.join("ssh");
    let queries = root.join("queries");
    crate::io::executable(&ssh, format!("#!/bin/sh\nif test \"$1\" = -G; then\n  printf '%s\\n' query >> {}\n  printf 'hostname 127.0.0.1\\nport 22\\naddressfamily any\\n'\n  exit\nfi\nfor command do :; done\nexec /bin/sh -c \"$command\"\n", quote(queries.to_str().unwrap())).as_bytes());
    let transport = OpenSsh::new(vec![ssh.to_str().unwrap().into()], "host".into(), Duration::ZERO).unwrap();
    let stop = Stop::default();
    let provider = crate::ssh::Provider::default();
    let (output, state) = run(&transport, "printf 'ready\\n'", &[], &stop).unwrap();
    assert_eq!((output.as_slice(), state.exit), (b"ready\n".as_slice(), Some(Exit::Status(0))));
    let helper = |pipe| {
        let params = SshOpenParams { pipe: Some(pipe), server: Some("/bin/true".into()), ..Default::default() };
        start(&transport, &params, "local", &[], &stop, &provider, None).unwrap().unwrap().0
    };
    drop(helper(true));
    assert!(!queries.exists(), "one-shot commands and SSH-only helpers never look up a UDP peer");
    let peer = helper(false).peer.unwrap();
    assert_eq!(peer, "127.0.0.1".parse::<std::net::IpAddr>().unwrap());
    assert_eq!(std::fs::read_to_string(&queries).unwrap().lines().count(), 1);
}
