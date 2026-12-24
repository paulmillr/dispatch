use super::*;

#[test]
fn a_failed_worker_reports_its_exit_instead_of_an_incidental_pipe_error() {
    let root=std::env::temp_dir().join(format!("replay-worker-exit-{}",std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("project")).unwrap();
    let mut worker=Worker::start(Path::new("/usr/bin/false"),&root,None,"source",false).unwrap();
    let error=worker.step(0,Vec::new(),[0;5],None,false).unwrap_err();
    drop(worker);
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!((error.kind(),error.to_string()),(io::ErrorKind::Other,"child helper exited exit status: 1".into()));
}
