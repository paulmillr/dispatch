use super::*;

/// The history rows pushed for one view until `wanted` holds for them and its newest state (checked as each comes).
fn heard(app:&mut App,object:u32,wanted:impl Fn(&[api::PtyHistoryRange],&api::PtyUpdate)->bool)->Vec<api::PtyHistoryRange>{
    let (mut pushed,mut last)=(Vec::new(),None);
    for _ in 0..{
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::State(s))) if s.object==object)||matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::History(h))) if h.object==object)))else{unreachable!()};
        match Notify::read(n.part,n.notify,&n.data){
            Some(Notify::Pty(notify::Pty::History(h)))=>pushed.push(h.history.range),
            Some(Notify::Pty(notify::Pty::State(s)))=>last=Some(s),
            _=>unreachable!(),
        }
        if last.as_ref().is_some_and(|s|wanted(&pushed,s)){return pushed}
    }
    unreachable!()
}
fn shows(s:&api::PtyUpdate,text:&[u8])->bool{s.state.as_ref().is_some_and(|s|s.lines.iter().any(|l|l.text.windows(text.len()).any(|w|w==text)))}
fn rows(ranges:&[api::PtyHistoryRange])->Vec<u64>{let mut rows=ranges.iter().flat_map(|r|r.start..r.end).collect::<Vec<_>>();rows.sort();rows}

/// The history a view's states list is pushed once (spec "push only what the receiver doesn't already have"): a block
/// that grew since its last push sends only its new rows, so a flooding pane's history costs its rows once, not once per
/// state (each one re-sent the whole open block). Then the view closed while its pane floods: the close answers, nothing
/// more comes for it, and the helper ends.
#[test]
fn a_views_history_rows_are_pushed_once_and_a_closed_flooding_view_gets_nothing_more(){
    let mut app=App::new();
    let command="seq 1 1000; read x; seq 1001 2000; read x; exec /usr/bin/yes".to_string();
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:Some(true),command:Some(script(&command)),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    app.call(2,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:2,pane,grid:None,above:None}.encoded());app.result(2);
    let mut pushed=Vec::new();
    for (call,last) in [(3,b"1000"),(4,b"2000")]{
        // The burst on screen and its scrollback pushed, then the next burst.
        let more=heard(&mut app,2,|pushed,s|shows(s,last)&&s.state.as_ref().is_some_and(|s|rows(pushed).last().is_some_and(|row|row+1>=s.history_end)));
        pushed.extend(more);
        app.call(call,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:2,bytes:b"\n".to_vec()}.encoded());app.result(call);
    }
    let all=rows(&pushed);let mut once=all.clone();once.dedup();
    assert_eq!(all.len(),once.len(),"rows pushed more than once: {} of {} ({pushed:?})",all.len()-once.len(),all.len());
    // Flooding now: closed, its answer comes, and after it nothing for that view.
    heard(&mut app,2,|_,s|shows(s,b"y"));
    app.call(5,commands::PtyClose::PART,commands::PtyClose::ID,api::PtyCloseParams{object:2}.encoded());
    app.call(6,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:3,key:api::MuxKey::Backends}.encoded());
    // In arrival order: what came for the view after its close's answer, until a later call's answer.
    let (mut closed,mut after)=(false,0);
    for _ in 0..{
        match app.take(|_|true){
            Envelope::Result(r) if r.call==5=>{assert!(matches!(r.outcome,Outcome::Ok(_)),"{:?}",r.outcome);closed=true}
            Envelope::Result(r) if r.call==6=>break,
            Envelope::Notify(n) if closed&&(matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::State(s))) if s.object==2)||matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::History(h))) if h.object==2))=>after+=1,
            _=>{}
        }
    }
    assert_eq!((closed,after),(true,0),"the close answered, then pty notifications for the closed view");
    app.end();
}
