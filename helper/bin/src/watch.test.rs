use super::*;

struct Scratch(PathBuf);
impl Scratch {
    fn new(label:&str)->Self {
        let path=std::env::temp_dir().join(format!("dispatch-watch-{label}-{}",std::process::id()));
        std::fs::create_dir_all(&path).unwrap();Self(path)
    }
}
impl Drop for Scratch {fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}

/// Logical consumers must not exhaust the account's native instance budget, steal
/// another consumer's events, or remove its subscriptions when one closes.
#[test]
fn independent_consumers_share_one_native_instance() {
    const CHILD:&str="DISPATCH_WATCH_BUDGET_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["watch::tests::independent_consumers_share_one_native_instance","--exact","--nocapture","--test-threads=1"])
            .env(CHILD,"1").status().unwrap();
        assert!(status.success(),"isolated instance-budget child failed: {status}");
        return;
    }
    let scratch=Scratch::new("budget");let root=&scratch.0;
    let instances=||std::fs::read_dir("/proc/self/fd").unwrap().filter_map(Result::ok)
        .filter(|entry|std::fs::read_link(entry.path()).is_ok_and(|path|path.as_os_str()=="anon_inode:inotify")).count();
    let before=instances();
    let first=Observer::new(Default::default(),"watch/test/first".into()).unwrap();
    let second=Observer::new(Default::default(),"watch/test/second".into()).unwrap();
    assert_eq!(instances(),before+1,"logical consumers must share the UID-budgeted native instance");
    let a=first.borrow_mut().watch(&root,false).unwrap();
    let b=second.borrow_mut().watch(&root,false).unwrap();
    std::fs::write(root.join("before"),b"one").unwrap();
    assert!(first.borrow_mut().changed().unwrap().contains(&a));
    assert!(second.borrow_mut().changed().unwrap().contains(&b),"first reader must not steal the second consumer's invalidation");
    first.borrow_mut().close().unwrap();
    std::fs::write(root.join("after"),b"two").unwrap();
    assert!(second.borrow_mut().changed().unwrap().contains(&b),"closing one consumer must preserve the other's shared watch");
    second.borrow_mut().close().unwrap();
    assert_eq!(instances(),before,"last close must release the native instance");
}

/// Parts advance in order. A later part may collect an event that arrived after
/// an earlier part stepped; that earlier part must remain pollable next pass.
#[test]
fn queued_invalidation_still_wakes_the_next_reactor_pass() {
    let scratch=Scratch::new("wake");let root=&scratch.0;
    let later=Observer::new(Default::default(),"watch/test/later".into()).unwrap();
    let earlier=Observer::new(Default::default(),"watch/test/earlier".into()).unwrap();
    let token=earlier.borrow_mut().watch(&root,false).unwrap();
    assert!(earlier.borrow_mut().changed().unwrap().is_empty());
    // Earlier has finished this pass. An event arrives before the later part runs.
    std::fs::write(root.join("between-parts"),b"changed").unwrap();
    later.borrow_mut().changed().unwrap();
    let fd=earlier.borrow().descriptor().unwrap().0.host().unwrap();
    let ready=crate::io::wait_on(&[(fd,true,false)],Some(0));
    assert!(ready[0].0,"a queued invalidation must wake the next reactor pass after another consumer drained native readiness");
    assert!(earlier.borrow_mut().changed().unwrap().contains(&token));
    assert!(!crate::io::wait_on(&[(fd,true,false)],Some(0))[0].0,"consuming pending work must clear readiness, not spin");
    earlier.borrow_mut().close().unwrap();
    later.borrow_mut().close().unwrap();
}

/// Removing or dropping a pending consumer must clear its wake without removing
/// another consumer's native subscription.
#[test]
fn removing_pending_consumers_clears_readiness_and_keeps_other_watches() {
    let scratch=Scratch::new("remove");let root=&scratch.0;
    let first=Observer::new(Default::default(),"watch/test/keep".into()).unwrap();
    let second=Observer::new(Default::default(),"watch/test/remove".into()).unwrap();
    let a=first.borrow_mut().watch(&root,false).unwrap();
    let b=second.borrow_mut().watch(&root,false).unwrap();
    let fd=first.borrow().descriptor().unwrap().0.host().unwrap();
    let ready=||crate::io::wait_on(&[(fd,true,false)],Some(0))[0].0;
    std::fs::write(root.join("one"),b"one").unwrap();
    assert!(first.borrow_mut().changed().unwrap().contains(&a));
    assert!(ready(),"unconsumed work must remain pollable");
    second.borrow_mut().unwatch(b);
    assert!(!ready(),"unwatch must clear pending work, not spin the helper");
    second.borrow_mut().watch(&root,false).unwrap();
    std::fs::write(root.join("two"),b"two").unwrap();
    assert!(first.borrow_mut().changed().unwrap().contains(&a));
    assert!(ready());
    drop(second);
    assert!(!ready(),"dropping a pending consumer must release its readiness");
    std::fs::write(root.join("three"),b"three").unwrap();
    assert!(ready());
    assert!(first.borrow_mut().changed().unwrap().contains(&a),"remaining subscription must survive another consumer's drop");
    assert!(!ready());
    first.borrow_mut().close().unwrap();
}

/// Recorded logical watchers must replay their invalidations and lifecycle even
/// after the watched filesystem is gone, without polling recorded host integers.
#[test]
#[cfg(feature="capture")]
fn shared_recorded_consumers_replay_after_the_native_paths_are_removed() {
    let scratch=Scratch::new("replay");let root=&scratch.0;
    let exercise=|tape:crate::tape::Tape|{
        let first=Observer::new(tape.clone(),"watch/test/record-first".into()).unwrap();
        let second=Observer::new(tape.clone(),"watch/test/record-second".into()).unwrap();
        let a=first.borrow_mut().watch(&root,false).unwrap();
        let b=second.borrow_mut().watch(&root,false).unwrap();
        if tape.replaying(){
            assert_eq!(first.borrow().descriptor().unwrap().0.host().unwrap_err().kind(),io::ErrorKind::Unsupported);
        }else{
            std::fs::write(root.join("recorded"),b"changed").unwrap();
            let fd=first.borrow().descriptor().unwrap().0.host().unwrap();
            assert!(crate::io::wait_on(&[(fd,true,false)],Some(0))[0].0);
        }
        assert!(first.borrow_mut().changed().unwrap().contains(&a));
        assert!(second.borrow_mut().changed().unwrap().contains(&b));
        first.borrow_mut().close().unwrap();second.borrow_mut().close().unwrap();
    };
    let record=crate::tape::Tape::record();exercise(record.clone());
    std::fs::remove_dir_all(&root).unwrap();
    let replay=crate::tape::Tape::replay(record.take().into_iter().map(|row|(0,row)).collect());
    exercise(replay.clone());replay.finish().unwrap();
}
