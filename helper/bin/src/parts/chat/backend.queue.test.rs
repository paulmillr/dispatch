//! Queue routing with a known harness binding, as upstream's host queue tests use a fake harness.
//! The terminal and foreground ownership checks still use a real PTY and process.
use super::*;

#[test]
fn a_claude_queue_is_owned_by_the_host_without_a_codex_connection() {
    let helper=crate::parts::helper::Helper::fixture(false);
    let native=helper.native();
    let parent=native.borrow().backend;
    // One program: a Mac's explicit command runs as `exec -l <command>` (native.rs prepare), never a shell script.
    let created=native.borrow_mut().create(&api::MuxCreateParams {
        parent,command:Some("/bin/cat".into()),..Default::default()
    },1,&crate::startup::Integration::default()).unwrap();
    let deadline=std::time::Instant::now()+std::time::Duration::from_secs(5);
    let process=loop {
        // The two identity samples can straddle exec; snapshot_with deliberately refuses that observation.
        match native.borrow_mut().current(created.pane) {
            Ok(process) if std::path::Path::new(&process.executable).file_name()==Some(std::ffi::OsStr::new("cat"))=>break process,
            Ok(_)=>{},Err(error) if error.kind()==std::io::ErrorKind::NotFound=>{},Err(error)=>panic!("foreground identity: {error}"),
        }
        assert!(std::time::Instant::now()<deadline,"the fixture's foreground program did not exec");
        std::thread::yield_now();
    };
    let binding=crate::chat::Binding {chat:1,terminal:created.pane,process,
        session:None,transcript:None,directory:"/".into()};
    let mut backend=Backend::new();backend.attach(helper);
    backend.receive(crate::chat::Event::Bound {binding:binding.clone(),value:api::ChatValue {
        key:"claude".into(),harness:"Claude Code".into(),busy:true,..Default::default()
    }});
    assert_eq!(backend.owner(&binding,None).unwrap(),binding.process,"the real foreground owner is authorized");
    let result=backend.dispatch(3,70,&api::command::Chat::QueueAdd(api::ChatQueueAddParams {
        chat:1,text:"Answer this after the current turn".into(),mode:api::ChatMode::PROMPT,..Default::default()
    }),0);
    assert_eq!(result.map_err(|error|error.kind()),Ok(true),"a non-native queue belongs to the host, not Codex");
    assert!(!backend.codex.as_ref().unwrap().owned(1));
    let queue=&backend.live[&1].value.queue;
    assert_eq!(queue.len(),1,"the accepted message is published in the Claude chat's state");
    let queued=&queue[0];
    assert!(!queued.id.is_empty());assert!(queued.revision>0);
    assert_eq!(queued.mode,api::ChatMode::PROMPT);
    assert_eq!(queued.preview,vec![api::ChatPreview::Text(api::ChatPreviewText{text:"Answer this after the current turn".into()})]);
    assert!(queued.editable);assert_eq!(queued.paused,None);
    assert_eq!(backend.clients[&3].replies,VecDeque::from([(70,Outcome::Ok(queued.encoded()))]),"a provisional queue answers its accepted memory operation");
}
