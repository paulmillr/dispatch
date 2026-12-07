use super::*;

/// Claims that turned tmux off leave a control client in the login terminal to that terminal, as in any other pane
/// (upstream 2dc162c9: an unclaimed mux runs as typed): no tmux backend opens for it, and once it ends (detached from
/// outside) its shell goes on there. Needs tmux.
#[test]
fn a_login_terminals_tmux_client_stays_its_output_while_claims_turn_tmux_off(){
    let mut app=App::new();
    let directory=std::fs::File::open(&app.root).unwrap();
    let server=Server{socket:PathBuf::from(format!("/proc/{}/fd/{}/claim.sock",std::process::id(),directory.as_raw_fd())),_directory:directory};
    let run=|args:&[&str]|{let output=Command::new(isolation::tool("tmux")).arg("-S").arg(&server.socket).args(args).output().unwrap();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));output.stdout};
    run(&["-f","/dev/null","new-session","-d","-s","fixture","/bin/sh"]);
    app.call(1,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded());app.result(1);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_))))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let native=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::NATIVE).unwrap().id;
    app.call(2,commands::MuxClaim::PART,commands::MuxClaim::ID,api::MuxClaimParams{kind:api::MuxKind::TMUX,enabled:false,close_launching:false}.encoded());app.result(2);
    let quote=|s:&str|format!("'{}'",s.replace('\'',"'\\''"));
    let command=format!("tmux -S {} -f /dev/null -CC attach -t fixture; printf 'AFTER_%s\\n' CLIENT; exec /bin/sh",quote(server.socket.to_str().unwrap()));
    app.call(3,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:Some(true),command:Some(command),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(3)).unwrap().pane;
    app.call(4,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:2,pane,grid:None,above:None}.encoded());app.result(4);
    app.call(5,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:3,key:api::MuxKey::Backend(api::MuxKeyBackend{id:native})}.encoded());app.result(5);
    // Its client runs (the native tree samples it in the pane): what it wrote first went through the helper by then.
    let panes=|t:&api::MuxTreeState|t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).filter(|p|p.id==pane).cloned().collect::<Vec<_>>();
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==3&&panes(&t).iter().any(|p|p.foreground.iter().any(|p|p.name=="tmux")))));
    run(&["detach-client","-s","fixture"]);
    let after=|s:&api::PtyUpdate|s.state.as_ref().is_some_and(|s|s.lines.iter().any(|l|l.text.windows(12).any(|w|w==b"AFTER_CLIENT")));
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::State(s))) if s.object==2&&after(&s))));
    // Everything the helper said meanwhile: no tmux backend, and the pane never a client's.
    let taken=app.records.iter().filter_map(|e|match e{Envelope::Notify(n)=>match Notify::read(n.part,n.notify,&n.data){
        Some(Notify::Mux(notify::Mux::Backends(b)))=>Some(b.backends.backends.iter().filter(|b|b.kind==api::MuxKind::TMUX&&b.target.is_some()).count()),
        Some(Notify::Mux(notify::Mux::Tree(t)))=>Some(panes(&t).iter().filter(|p|p.client.is_some()).count()),_=>None},_=>None}).sum::<usize>();
    assert_eq!(taken,0);
    app.end();
}
