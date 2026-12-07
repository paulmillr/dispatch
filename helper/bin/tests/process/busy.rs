use super::*;

/// Display and dismissal use the same real shell inspection, including a background job on its terminal.
#[test]
fn native_busy_state_and_dismissal_share_the_physical_idle_check(){
    let mut app=App::new();
    let outcome=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||{
    app.call(1,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded());app.result(1);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_))))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let backend=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::NATIVE).unwrap().id;
    app.call(2,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:Some(true),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(2)).unwrap().pane;
    app.call(3,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:1,pane,grid:None,above:None}.encoded());app.result(3);
    app.call(4,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:2,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(4);
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.id==pane&&!p.foreground.is_empty()))));
    let marker=app.root.join("background-job");let done=app.root.join("background-reaped");
    let quote=|path:&std::path::Path|format!("'{}'",path.to_str().unwrap().replace('\'',"'\\''"));
    struct Job(Option<i32>);
    impl Drop for Job{fn drop(&mut self){if let Some(pid)=self.0{unsafe extern "C"{fn kill(pid:i32,signal:i32)->i32;}unsafe{kill(pid,9);}}}}
    let mut job=Job(None);
    let mut observed=Vec::new();
    for (at,busy) in [false,true,false].into_iter().enumerate(){
        if at!=0{
            let command=if busy{format!("sleep 600 & echo $! > {}\n",quote(&marker))}else{format!("kill {}; wait {}; echo done > {}\n",job.0.unwrap(),job.0.unwrap(),quote(&done))};
            let call=10+at as u64;
            app.call(call,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:1,bytes:command.into_bytes()}.encoded());app.result(call);
            let ready=if busy{&marker}else{&done};let start=Instant::now();
            // The shell creates its marker before echo writes the line: wait for the whole line.
            for _ in 0..{if std::fs::read_to_string(ready).is_ok_and(|text|text.ends_with('\n')){break}assert!(start.elapsed()<Duration::from_secs(30),"shell did not finish its fixture command");io::wait(&[],Some(10));}
            if busy{job.0=Some(std::fs::read_to_string(&marker).unwrap().trim().parse().unwrap());}else{job.0=None;}
        }
        let call=20+at as u64;
        app.call(call,commands::MuxDismiss::PART,commands::MuxDismiss::ID,api::MuxDismissParams{node:pane,check:true,..Default::default()}.encoded());
        let checked=commands::MuxDismiss::read_result(&app.result(call)).unwrap();
        // Opening a new object returns the current whole tree after the completed physical check.
        let object=30+at as u32;let call=30+at as u64;
        app.call(call,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(call);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==object)))else{unreachable!()};
        let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
        let state=t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).find(|p|p.id==pane).unwrap();
        observed.push((state.busy,checked.closed,checked.confirmation,checked.detached));
        assert_eq!(observed.last(),Some(&(Some(busy),false,busy,false)));
    }
    assert_eq!(observed,vec![(Some(false),false,false,false),(Some(true),false,true,false),(Some(false),false,false,false)]);
    }));
    app.end();
    if let Err(error)=outcome{std::panic::resume_unwind(error)}
}
