use super::*;

#[test]
fn a_running_config_query_can_be_cancelled_before_opening_a_channel() {
    let (cancel, stopped) = UnixStream::pair().unwrap();
    let (directory, ready) = (std::env::temp_dir(), format!("dispatch-config-query-{}", std::process::id()));
    let marker = directory.join(ready);
    let command = ["/bin/sh", "-c", "if [ \"$1\" = -G ]; then echo $$ > \"$MARKER\"; exec sleep 4; fi; exit 97", "ssh"];
    let ssh = OpenSsh::new(command.map(str::to_owned).to_vec(), "test.invalid".into(), Duration::ZERO).unwrap()
        .environment([("MARKER".into(), marker.to_str().unwrap().into())].into());
    let opener = std::thread::spawn(move || Stop(vec![stopped.into()]).run(ssh.exec("true".into())));
    let wait = Instant::now();
    while std::fs::metadata(&marker).is_err() && wait.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let started = std::fs::read_to_string(&marker).is_ok();
    let then = Instant::now();
    drop(cancel);
    let result = opener.join().unwrap();
    let elapsed = then.elapsed();
    if started { std::fs::remove_file(&marker).unwrap(); }
    assert!(started, "the config query must be running before cancellation");
    assert_eq!(result.err().map(|error| error.kind()), Some(io::ErrorKind::Interrupted));
    assert!(elapsed < Duration::from_secs(1), "cancellation waited for ssh -G: {elapsed:?}");
}

/// What `ssh -G` printed for a destination: its keys in ssh's own lowercase.
fn printed(lines: &[&str]) -> String { lines.iter().map(|line| format!("{line}\n")).collect() }

/// No resolver may run: a name must not be looked up at all.
fn none(name: &str, _: u16) -> io::Result<Vec<IpAddr>> { panic!("looked up {name}") }

/// A command over a master adds the riding block, whose `-F /dev/null` hides the login's configuration from `ssh -G`:
/// the login's own words are what reach the host (the alias 'server' of `Host server / HostName 192.0.2.2`).
#[test]
fn a_command_over_a_master_is_located_by_the_logins_own_words() {
    let login: Vec<String> = ["/bin/sh", "-c", "set -- ssh -F /home/u/.ssh/config \"$@\"", "ssh"].map(String::from).to_vec();
    let riding: Vec<String> = login.iter().cloned().chain(super::super::riding("/run/master").map(String::from)).collect();
    assert_eq!((super::login(&riding), super::login(&login)), (&login[..], &login[..]));
    let environment = [("SAMPLE_SENT".into(), "a value".into())].into_iter().collect();
    let channel: Vec<_> = login.iter().cloned().chain(super::super::channel_arguments("/run/master", &environment)).collect();
    let expected: Vec<_> = login.iter().cloned().chain(["-o", "SendEnv=SAMPLE_SENT"].map(String::from)).collect();
    assert_eq!(super::login(&channel), &expected, "SendEnv keeps host lookup on the login's configuration, not -F /dev/null");
}

/// An address HostName is the address: nothing is resolved, the typed alias least of all.
#[test]
fn an_address_hostname_is_used_without_a_lookup() {
    let found = |text: &str| address(text, none);
    assert_eq!((found(&printed(&["hostname 192.0.2.2", "port 22", "addressfamily any"])),
                found(&printed(&["hostname 2001:db8::2", "port 2222", "addressfamily any"])),
                found(&printed(&["hostname 192.0.2.2", "port 22", "addressfamily inet6"]))),
               (Ok("192.0.2.2".parse().unwrap()), Ok("2001:db8::2".parse().unwrap()),
                Err("192.0.2.2 has no address of ssh's AddressFamily".to_string())));
}

/// A name HostName is resolved (the name ssh resolves, never the alias), keeping ssh's AddressFamily.
#[test]
fn a_name_hostname_is_resolved_as_ssh_resolves_it() {
    let asked = std::cell::RefCell::new(Vec::new());
    let found = address(&printed(&["hostname mything.example", "port 2222", "addressfamily inet6"]), |name, port| {
        asked.borrow_mut().push((name.to_string(), port));
        Ok(vec!["198.51.100.7".parse().unwrap(), "2001:db8::7".parse().unwrap()])
    });
    assert_eq!((found, asked.into_inner()), (Ok("2001:db8::7".parse().unwrap()), vec![("mything.example".to_string(), 2222)]));
}

/// Through a jump host or a proxy only that hop reaches the host: no address, and nothing resolved.
#[test]
fn a_hop_has_no_address() {
    let found = |lines: &[&str]| address(&printed(lines), none);
    assert_eq!((found(&["hostname 192.0.2.2", "port 22", "proxyjump jump.example"]),
                found(&["hostname host.example", "port 22", "proxycommand nc %h %p"])),
               (Err(crate::relay::MULTIHOP.to_string()), Err(crate::relay::MULTIHOP.to_string())));
}
