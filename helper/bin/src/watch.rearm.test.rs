use super::*;

struct Scratch(PathBuf);
impl Scratch {
    fn new(label:&str)->Self {
        let path=std::env::temp_dir().join(format!("dispatch-rearm-{label}-{}",std::process::id()));
        let _=std::fs::remove_dir_all(&path);std::fs::create_dir_all(&path).unwrap();Self(std::fs::canonicalize(path).unwrap())
    }
}
impl Drop for Scratch {fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}

/// Whether the observer tells of `id` changing within 5 s, taking what it tells meanwhile: macOS's FSEvents tell a
/// moment after the change (a reactor waits on the observer's descriptor, as this does).
fn seen(observer:&Shared,id:u64)->bool {
    let (descriptor,_)=observer.borrow().descriptor().unwrap();
    let until=std::time::Instant::now()+std::time::Duration::from_secs(5);
    while std::time::Instant::now()<until {
        crate::io::wait(&[(descriptor.host().unwrap(),false)],Some(100));
        if observer.borrow_mut().changed().expect("changes are no error of the observer").contains(&id){return true}
    }
    false
}
/// A watched directory replaced by a link to itself (repository content: a checkout) cannot be armed again: that
/// target ends and counts as changed, the observer and its other targets go on (the error ended the helper).
#[test]
fn a_target_that_cannot_be_armed_again_ends_alone() {
    let scratch=Scratch::new("loop");let root=&scratch.0;
    let (looped,kept)=(root.join("looped"),root.join("kept"));
    std::fs::create_dir(&looped).unwrap();std::fs::create_dir(&kept).unwrap();
    let observer=Observer::new(Default::default(),"watch/test/rearm".into()).unwrap();
    let a=observer.borrow_mut().watch(&looped,false).unwrap();
    let b=observer.borrow_mut().watch(&kept,false).unwrap();
    std::fs::remove_dir(&looped).unwrap();
    std::os::unix::fs::symlink("looped",&looped).unwrap();
    assert!(seen(&observer,a),"the ended target is looked at once more");
    assert!(observer.borrow().targets[&a].keys.is_empty(),"the ended target holds no watch");
    std::fs::write(kept.join("file"),b"one").unwrap();
    assert!(seen(&observer,b),"the other target is still watched");
    observer.borrow_mut().close().unwrap();
}

/// A target named through a link is watched where the link pointed when it was armed; a link put in place of a watched
/// directory later is not followed.
#[test]
fn a_target_is_armed_where_its_link_pointed_first() {
    let scratch=Scratch::new("link");let root=&scratch.0;
    let (real,link)=(root.join("real"),root.join("link"));
    std::fs::create_dir(&real).unwrap();std::os::unix::fs::symlink("real",&link).unwrap();
    let observer=Observer::new(Default::default(),"watch/test/link".into()).unwrap();
    let id=observer.borrow_mut().watch(&link,false).unwrap();
    std::fs::write(real.join("file"),b"one").unwrap();
    assert!(seen(&observer,id),"what changes behind the link is seen");
    observer.borrow_mut().close().unwrap();
}

/// A watched directory tells of a Unix socket bound in it (a launch waits for its App Server's this way: launch.rs
/// `server`) and of a write to a file already in it (an open Files listing shows its new size). FSEvents reports no
/// socket's creation, kqueue on a directory no file's write: a Mac needs both.
#[test]
fn a_socket_bound_and_a_file_written_in_a_watched_directory_are_seen() {
    let scratch=Scratch::new("bound");let directory=scratch.0.join("d");
    std::fs::create_dir(&directory).unwrap();std::fs::write(directory.join("file"),b"one").unwrap();
    let observer=Observer::new(Default::default(),"watch/test/bound".into()).unwrap();
    let id=observer.borrow_mut().watch(&directory,false).unwrap();
    let _listener=std::os::unix::net::UnixListener::bind(directory.join("s.sock")).unwrap();
    assert!(seen(&observer,id),"the socket bound is seen");
    // Whatever else the bind brought is taken before the write.
    std::thread::sleep(std::time::Duration::from_millis(300));let _=observer.borrow_mut().changed();
    std::fs::write(directory.join("file"),b"two, longer").unwrap();
    assert!(seen(&observer,id),"the write to a file already there is seen");
    observer.borrow_mut().close().unwrap();
}
