use super::*;

#[test]
fn a_closed_worker_rejects_further_writes() {
    use crate::parts::work::{Executor,Rejected};
    let mut worker=Executor::new(1,128).unwrap();
    worker.close();
    let submitted=worker.submit(1,||Ok::<(),io::Error>(())).unwrap_err();
    assert_eq!(submitted,Rejected::Closed);
    for _ in 0.. {
        worker.drain_with(|_,_|{}).unwrap();
        if worker.finish().unwrap() {break}
        crate::io::wait(&[(std::os::fd::AsRawFd::as_raw_fd(&worker),false)],None);
    }
}
