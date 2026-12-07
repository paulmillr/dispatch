use super::*;

#[test]
fn retain_the_bootstrap_name_separately_from_the_initial_address() {
    for (host, original, expected) in [
        ("host.example", None, Some("host.example")),
        ("192.0.2.1", Some("host.example"), Some("host.example")),
        ("2001:db8::1", Some("host.example"), Some("host.example")),
        ("alias", Some("host.example"), Some("host.example")),
        ("192.0.2.1", None, None),
        ("2001:db8::1", None, None),
        ("fe80::1%3", None, None),
        ("fe80::1%eth0", None, None),
        ("host.example", Some("192.0.2.1"), None),
        ("host.example", Some("fe80::1%3"), None),
    ] {
        assert_eq!(name(host, original), expected.map(String::from), "{host}, {original:?}");
    }
}

#[test]
fn worker_returns_whole_results_and_wakes_the_event_loop() {
    let (entered, starts) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let mut worker = Worker::new(move || {
        entered.send(()).unwrap();
        released.recv().unwrap()
    }).unwrap();
    assert_eq!(worker.take().unwrap(), None);
    for (id, result) in [(7, vec![1, 2]), (9, vec![]), (12, vec![3])] {
        worker.request(id).unwrap();
        starts.recv().unwrap();
        assert_eq!(worker.take().unwrap(), None);
        release.send(result.clone()).unwrap();
        assert_eq!(crate::sys::wait(&[worker.as_raw_fd()], None), [true]);
        assert_eq!(worker.take().unwrap(), Some((id, result)));
        assert_eq!(worker.take().unwrap(), None);
    }
}

#[test]
fn a_pending_lookup_does_not_block_drop_or_leave_the_worker_running() {
    let (entered, starts) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let (ended, end) = std::sync::mpsc::channel();
    struct Guard(std::sync::mpsc::Sender<()>);
    impl Drop for Guard {
        fn drop(&mut self) { self.0.send(()).unwrap(); }
    }
    let guard = Guard(ended);
    let mut worker = Worker::new(move || {
        let _ = &guard;
        entered.send(()).unwrap();
        released.recv().unwrap()
    }).unwrap();
    worker.request(1).unwrap();
    starts.recv().unwrap();
    drop(worker);
    release.send(vec![1]).unwrap();
    end.recv().unwrap();
}
