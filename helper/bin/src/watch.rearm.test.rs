use super::*;

struct Scratch(PathBuf);
impl Scratch {
    fn new(label:&str)->Self {
        let path=std::env::temp_dir().join(format!("dispatch-rearm-{label}-{}",std::process::id()));
        let _=std::fs::remove_dir_all(&path);std::fs::create_dir_all(&path).unwrap();Self(std::fs::canonicalize(path).unwrap())
    }
}
impl Drop for Scratch {fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}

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
    let changed=observer.borrow_mut().changed().expect("a target that cannot be armed again is no error of the observer");
    assert!(changed.contains(&a),"the ended target is looked at once more");
    assert!(observer.borrow().targets[&a].keys.is_empty(),"the ended target holds no watch");
    std::fs::write(kept.join("file"),b"one").unwrap();
    assert!(observer.borrow_mut().changed().unwrap().contains(&b),"the other target is still watched");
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
    assert!(observer.borrow_mut().changed().unwrap().contains(&id),"what changes behind the link is seen");
    observer.borrow_mut().close().unwrap();
}
