use super::*;

/// Invalidation during a read is retained, while a reopen replaces pending reads and removed paths get new tokens.
#[test]
fn pending_reads_follow_their_subscription_generation() {
    if isolation::isolated() { return; }
    let path = std::env::temp_dir().join(format!("dispatch-listing-watch-{}",std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    let helper = crate::watch::Observer::new(crate::tape::Tape::default(),"files/test/watch".into()).unwrap();
    let mut watch = Watch::new(helper);
    let root = Vec::new();
    assert!(watch.begin(&root,&path).unwrap());
    let token = watch.token(&root).unwrap();
    watch.invalidate(&BTreeSet::from([token]));
    assert_eq!(watch.ready(),Vec::<Below>::new());
    watch.finish(&root,&path,Some(&api::FilesListing::default()));
    assert_eq!(watch.ready(),vec![root.clone()]);
    assert!(watch.begin(&root,&path).unwrap());
    watch.finish(&root,&path,Some(&api::FilesListing::default()));
    assert_eq!(watch.ready(),Vec::<Below>::new());
    assert!(watch.begin(&root,&path).unwrap());
    watch.reopen(true);
    assert_eq!(watch.ready(),vec![root.clone()]);
    assert!(watch.begin(&root,&path).unwrap());
    let child = vec![b"child".to_vec()];
    std::fs::create_dir(path.join("child")).unwrap();
    assert!(watch.begin(&child,&path.join("child")).unwrap());
    let before = watch.token(&child).unwrap();
    std::fs::remove_dir(path.join("child")).unwrap();
    watch.finish(&root,&path,Some(&api::FilesListing::default()));
    assert_eq!((watch.token(&child),watch.ready()),(None,Vec::<Below>::new()));
    std::fs::create_dir(path.join("child")).unwrap();
    assert!(watch.begin(&child,&path.join("child")).unwrap());
    assert_ne!(watch.token(&child),Some(before));
    watch.reopen(false);
    assert_eq!((watch.token(&child),watch.ready()),(None,vec![root]));
    drop(watch);std::fs::remove_dir_all(path).unwrap();
}
