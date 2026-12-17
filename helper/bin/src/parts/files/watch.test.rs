use super::*;

/// Invalidation during a read is retained, while a reopen replaces pending reads and removed paths get new tokens.
#[test]
fn pending_reads_follow_their_subscription_generation() {
    if isolation::isolated() { return; }
    let path = std::env::temp_dir().join(format!("dispatch-listing-watch-{}",std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    let helper = crate::watch::Observer::new(crate::tape::Tape::default(),"files/test/watch".into()).unwrap();
    let mut watch = Watch::new(helper, std::path::PathBuf::from("/nonexistent-home"));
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

/// Listing a Mac's home or a parent of guarded folders never watches what macOS would ask about (the open would wait
/// for the prompt on the reactor); their siblings, and folders inside them once opened, are watched as any other.
#[test]
fn guarded_places_are_listed_but_not_watched() {
    let home = std::path::Path::new("/Users/sam");
    let mac = cfg!(target_os = "macos");
    for path in ["/Users/sam/Desktop", "/Users/sam/Documents", "/Users/sam/Downloads", "/Users/sam/Library/Mobile Documents",
                 "/Users/sam/Pictures/Photos Library.photoslibrary", "/Users/sam/Library/Containers/com.example.notes",
                 "/Users/sam/Library/Group Containers/group.example", "/Users/sam/Library/CloudStorage/Drive-sam",
                 "/Volumes/Backup", "/System/Volumes/Data/Users/sam/Desktop"] {
        assert_eq!(guarded(std::path::Path::new(path), home), mac, "{path}");
    }
    for path in ["/Users/sam/Developer", "/Users/sam/Desktop/notes", "/Users/sam/Library", "/Users/sam/Library/Containers",
                 "/Users/sam/Pictures", "/Users/other/Desktop", "/Volumes"] {
        assert!(!guarded(std::path::Path::new(path), home), "{path}");
    }
}
