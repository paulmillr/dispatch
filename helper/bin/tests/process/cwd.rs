use super::*;
use std::os::unix::ffi::OsStrExt;

/// The captured Consent failure published OSC7's URI as the next native child's OS cwd.
/// A real terminal producer reports its own cwd; the next child uses exactly the typed tree's path.
#[test]
fn reported_terminal_directory_can_start_the_next_native_child() {
    for scheme in ["kitty-shell-cwd","file"] {
        let mut app=App::new();
        let directory=app.root.join("working space # percent %");
        std::fs::create_dir(&directory).unwrap();
        app.call(1,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded());
        app.result(1);
        let Envelope::Notify(backends)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(api::Notify::read(n.part,n.notify,&n.data),Some(api::Notify::Mux(notify::Mux::Backends(_)))))) else{unreachable!()};
        let Some(api::Notify::Mux(notify::Mux::Backends(backends)))=api::Notify::read(backends.part,backends.notify,&backends.data) else{unreachable!()};
        let backend=backends.backends.backends.iter().find(|b|b.kind==api::MuxKind::NATIVE).unwrap().id;
        app.call(2,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:2,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());
        app.result(2);
        let Envelope::Notify(tree)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(api::Notify::read(n.part,n.notify,&n.data),Some(api::Notify::Mux(notify::Mux::Tree(ref t))) if t.object==2))) else{unreachable!()};
        let Some(api::Notify::Mux(notify::Mux::Tree(tree)))=api::Notify::read(tree.part,tree.notify,&tree.data) else{unreachable!()};
        let parent=tree.tree.sessions[0].id;
        let command=format!("/usr/bin/python3 -c 'import os,urllib.parse; print(\"\\x1b]7;{scheme}://hostname\"+urllib.parse.quote(os.getcwd())+\"\\x07\",end=\"\",flush=True)'; exec /bin/sh");
        app.call(3,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent,axis:None,directory:Some(directory.as_os_str().as_bytes().to_vec()),command:Some(script(&command)),wait:false,login:None,detached:false,environment:None}.encoded());
        let first=commands::MuxCreate::read_result(&app.result(3)).unwrap().pane;
        let Envelope::Notify(tree)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(api::Notify::read(n.part,n.notify,&n.data),Some(api::Notify::Mux(notify::Mux::Tree(ref t))) if t.object==2&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.id==first&&p.directory.is_some())))) else{unreachable!()};
        let Some(api::Notify::Mux(notify::Mux::Tree(tree)))=api::Notify::read(tree.part,tree.notify,&tree.data) else{unreachable!()};
        let reported=tree.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).find(|p|p.id==first).unwrap().directory.clone().unwrap();
        app.call(4,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent,axis:None,directory:Some(reported.clone()),command:Some(script("exit 0")),wait:false,login:None,detached:false,environment:None}.encoded());
        let next=commands::MuxCreate::read_result(&app.result(4)).unwrap().pane;
        assert_eq!((reported,next!=first),(directory.as_os_str().as_bytes().to_vec(),true));
        app.end();
    }
}
