//! Pi's verified native session, authenticated extension stream, and transcript projection.
//! Native events enter the shared Chat owner; this module does not own helper-wire state.
use json::Json;
use messages::api::{self,ChatRecord, ChatKind};

/// Pi's existing bounded transcript line policy.
const LIMIT: usize = 4_194_304;
pub(crate) const SCRIPT: &[u8] = include_bytes!("pi.js");
const MARKER: &[u8] = b"// Dispatch's opt-in bridge for an existing interactive Pi session.\n";
const OWNER: &str = "Dispatch Pi chat extension";
/// Earlier scripts, which a copy installed without a receipt may be. A change to `pi.js` adds the digest it had.
const OLD: [&str; 3] = ["b8ddc01d467b01e101ff76356819268dd1e5317dd01b8e3df494341f180d9761",
    "283cd047d42f10b7b5db8ac4a9bc1948c4174da3aec1682e51ff40d25ce8af21",
    "8f16d39680516e5b7e343b8380bdde6096efe0e7a49f7cd1533f8bf2076186a1"];
use crate::{process::{self,discovery},value::{self,View}};
use std::{collections::BTreeMap,io::{self,Read},os::{unix::{ffi::OsStringExt,fs::{MetadataExt,OpenOptionsExt}}},path::{Path,PathBuf}};

pub(super) const SETUP:&str="Pi has not published a live Chat session. Enable the Pi Chat extension, then run /reload in Terminal.";
const NAMES:[&str;2]=["HOME","PI_CODING_AGENT_DIR"];
fn invalid()->io::Error{io::ErrorKind::InvalidData.into()}

fn require_events(version:&str, method:&str)->io::Result<()> {
    if method == "probe" || version == "extension-v2" { return Ok(()) }
    Err(io::Error::other("unavailable: Update the Pi chat extension in Dispatch Settings, then run /reload in Pi."))
}

#[cfg(test)]
#[test]
fn outdated_extensions_can_be_discovered_but_cannot_control_chat() {
    for version in ["extension-v1", "unknown", "extension-v3"] {
        assert!(require_events(version, "probe").is_ok());
        for method in ["state", "prompt", "configure", "abort", "subscribe", "answer"] {
            let error = require_events(version, method).unwrap_err();
            assert!(error.to_string().contains("unavailable"));
            assert!(error.to_string().contains("/reload"));
        }
    }
    for method in ["probe", "state", "prompt", "configure", "abort", "subscribe", "answer"] {
        assert!(require_events("extension-v2", method).is_ok());
    }
    assert!(std::str::from_utf8(SCRIPT).unwrap().contains("version: \"extension-v2\""));
}

/// An update replaces, and an uninstall removes, what Dispatch wrote: the script its receipt names, or a script of
/// this or an earlier version without one. Anything edited since is the user's.
#[cfg(test)]
#[test]
fn only_a_script_dispatch_wrote_is_its_own() {
    let digest = |script: &[u8]| messages::sha256::hash(script).iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let receipt = |owner: &str, script: &[u8]| format!(r#"{{"schema":1,"owner":"{owner}","path":"/p","sha256":"{}"}}"#, digest(script)).into_bytes();
    let earlier = [MARKER, b"// an earlier version\n"].concat();
    let edited = [&earlier[..], b"// edited\n"].concat();
    assert!(installed(&earlier, Some(&receipt(OWNER, &earlier))));
    assert!(!installed(&edited, Some(&receipt(OWNER, &earlier))));
    assert!(!installed(&earlier, Some(&receipt("someone else", &earlier))));
    assert!(installed(SCRIPT, None));
    assert!(!installed(&earlier, None), "no receipt, and no version Dispatch shipped");
    assert!(!OLD.contains(&digest(SCRIPT).as_str()), "OLD holds the versions before this one");
}

/// A prompt's acceptance receipt is not the conversation's state: Pi answers with its state before the turn starts
/// (busy false), and the subscription's working state follows. Publishing the receipt showed an idle Pi beside the
/// new prompt, and the app sent its next queued message into the busy turn (SSH Pi tmux queue step).
#[cfg(test)]
#[test]
fn a_prompt_acceptance_receipt_does_not_publish_its_idle_snapshot() {
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::time::{Duration,Instant};
    let directory=std::env::temp_dir().join(format!("pi-receipt-{}",std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    // A short address for a long temporary directory, valid in this process (hooks.rs).
    let (_held,path)=crate::surface::socket(&directory.join("socket")).unwrap();
    let listener=UnixListener::bind(&path).unwrap();listener.set_nonblocking(true).unwrap();
    let helper=crate::parts::helper::Helper::fixture(false);
    let mut pi=Pi::new(&helper);
    let process=process::snapshot(std::process::id()).unwrap().process;
    let binding=crate::chat::Binding{chat:1,terminal:0,process:process.clone(),session:Some("session".into()),transcript:None,directory:"/".into()};
    let registration=Registration{session:"session".into(),token:"token".into(),socket:path.clone(),transcript:None,leaf:None,version:"extension-v2".into()};
    let found=Found{pane:0,owner:process.clone(),process,arguments:Vec::new(),directory:"/".into(),raw:Vec::new(),fallback:"/".into(),revision:0};
    let idle=api::ChatValue{busy:false,activity:Some("idle".into()),draft:Some(String::new()),leaf:Some("before".into()),..Default::default()};
    pi.sessions.insert(1,Session{binding,registration:Some(registration),value:idle,found,records:BTreeMap::new(),catalog:None,first:None,turns:Turns::default()});
    pi.call(7,&api::command::Chat::Send(api::ChatSendParams{chat:1,text:"first".into(),mode:api::ChatMode::PROMPT,..Default::default()}),0).unwrap();
    let state=|leaf:&str|Json::Object(vec![("sessionId".into(),Json::Text("session".into())),("leafId".into(),Json::Text(leaf.into())),("busy".into(),Json::Bool(false)),("editor".into(),Json::Text(String::new()))]);
    let (mut peers,mut methods,mut events)=(Vec::new(),Vec::new(),Vec::new());
    let until=Instant::now()+Duration::from_secs(5);
    while !events.iter().any(|event|matches!(event,crate::chat::Event::Reply{call:7,..})) {
        if let Ok((peer,_))=listener.accept(){peer.set_nonblocking(true).unwrap();peers.push((peer,Vec::new()));}
        for (peer,pending) in &mut peers {
            let mut bytes=[0;4096];
            match peer.read(&mut bytes){Ok(n)=>pending.extend_from_slice(&bytes[..n]),Err(e) if e.kind()==io::ErrorKind::WouldBlock=>{},Err(e)=>panic!("{e}")}
            let Some(end)=pending.iter().position(|b|*b==b'\n') else{continue};
            let request=super::json::read_with(&pending[..end],512).unwrap();pending.drain(..=end);
            let method=text(&request,"method");
            // The check before sending sees the idle Pi; the prompt's answer is the receipt Pi takes as it accepts,
            // with the prompt already its leaf ("accepted") and its turn not started (busy false).
            let leaf=if method=="prompt"{"accepted"}else{"before"};methods.push(method);
            let response=Json::Object(vec![("id".into(),request.get("id").unwrap().clone()),("ok".into(),Json::Bool(true)),("sessionId".into(),Json::Text("session".into())),("state".into(),state(leaf))]);
            peer.write_all((response.write()+"\n").as_bytes()).unwrap();
        }
        events.extend(pi.step(0).unwrap());
        assert!(Instant::now()<until,"Pi send did not finish");std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(methods,["state","prompt"]);
    assert!(events.iter().any(|event|matches!(event,crate::chat::Event::Reply{call:7,outcome:api::Outcome::Ok(bytes)} if api::ChatSent::decode(bytes).is_some_and(|sent|sent.written))));
    let published=events.iter().filter_map(|event|match event{crate::chat::Event::Value{value,..}=>value.leaf.clone(),_=>None}).collect::<Vec<_>>();
    assert!(!published.iter().any(|leaf|leaf=="accepted"),"the acceptance receipt was published: {published:?}");
    assert_eq!(pi.sessions[&1].value.leaf.as_deref(),Some("before"));
    // The subscription's own state event still publishes the working turn.
    let mut working=Vec::new();
    let event=Json::Object(vec![("event".into(),Json::Text("state".into())),("sessionId".into(),Json::Text("session".into())),("value".into(),Json::Object(vec![("sessionId".into(),Json::Text("session".into())),("leafId".into(),Json::Text("accepted".into())),("busy".into(),Json::Bool(true)),("editor".into(),Json::Text(String::new()))]))]);
    let attachments=pi.attachments.clone();
    Pi::notice(&attachments,pi.sessions.get_mut(&1).unwrap(),&event,&mut working).unwrap();
    assert!(matches!(&working[..],[crate::chat::Event::Value{value,..}] if value.busy&&value.leaf.as_deref()==Some("accepted")));
    drop(pi);drop(peers);drop(listener);std::fs::remove_dir_all(&directory).unwrap();
}

/// A send refused because Pi's own prompt in Terminal holds text names that text (`terminal_draft`), so Chat can offer
/// Clear and Open in terminal (0.1.9 10df29d1e); a busy Pi is still an unsent message.
#[cfg(test)]
#[test]
fn a_send_while_pis_prompt_holds_text_is_a_terminal_draft() {
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::time::{Duration,Instant};
    for (busy,editor) in [(false,"half a thought"),(true,"")] {
        let directory=std::env::temp_dir().join(format!("pi-draft-{}-{busy}",std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let (_held,path)=crate::surface::socket(&directory.join("socket")).unwrap();
        let listener=UnixListener::bind(&path).unwrap();listener.set_nonblocking(true).unwrap();
        let helper=crate::parts::helper::Helper::fixture(false);
        let mut pi=Pi::new(&helper);
        let process=process::snapshot(std::process::id()).unwrap().process;
        let binding=crate::chat::Binding{chat:1,terminal:0,process:process.clone(),session:Some("session".into()),transcript:None,directory:"/".into()};
        let registration=Registration{session:"session".into(),token:"token".into(),socket:path.clone(),transcript:None,leaf:None,version:"extension-v2".into()};
        let found=Found{pane:0,owner:process.clone(),process,arguments:Vec::new(),directory:"/".into(),raw:Vec::new(),fallback:"/".into(),revision:0};
        let idle=api::ChatValue{busy:false,activity:Some("idle".into()),draft:Some(String::new()),leaf:Some("before".into()),..Default::default()};
        pi.sessions.insert(1,Session{binding,registration:Some(registration),value:idle,found,records:BTreeMap::new(),catalog:None,first:None,turns:Turns::default()});
        pi.call(7,&api::command::Chat::Send(api::ChatSendParams{chat:1,text:"first".into(),mode:api::ChatMode::PROMPT,..Default::default()}),0).unwrap();
        let state=Json::Object(vec![("sessionId".into(),Json::Text("session".into())),("leafId".into(),Json::Text("before".into())),("busy".into(),Json::Bool(busy)),("editor".into(),Json::Text(editor.into()))]);
        let (mut peers,mut methods,mut events)=(Vec::new(),Vec::new(),Vec::new());
        let until=Instant::now()+Duration::from_secs(5);
        while !events.iter().any(|event|matches!(event,crate::chat::Event::Reply{call:7,..})) {
            if let Ok((peer,_))=listener.accept(){peer.set_nonblocking(true).unwrap();peers.push((peer,Vec::new()));}
            for (peer,pending) in &mut peers {
                let mut bytes=[0;4096];
                match peer.read(&mut bytes){Ok(n)=>pending.extend_from_slice(&bytes[..n]),Err(e) if e.kind()==io::ErrorKind::WouldBlock=>{},Err(e)=>panic!("{e}")}
                let Some(end)=pending.iter().position(|b|*b==b'\n') else{continue};
                let request=super::json::read_with(&pending[..end],512).unwrap();pending.drain(..=end);
                methods.push(text(&request,"method"));
                let response=Json::Object(vec![("id".into(),request.get("id").unwrap().clone()),("ok".into(),Json::Bool(true)),("sessionId".into(),Json::Text("session".into())),("state".into(),state.clone())]);
                peer.write_all((response.write()+"\n").as_bytes()).unwrap();
            }
            events.extend(pi.step(0).unwrap());
            assert!(Instant::now()<until,"Pi send did not finish");std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(methods,["state"],"nothing sent to Pi");
        let reply=events.iter().find_map(|event|match event{crate::chat::Event::Reply{call:7,outcome}=>Some(outcome.clone()),_=>None}).unwrap();
        if busy {
            assert!(matches!(&reply,api::Outcome::Error(message) if message.starts_with("not_ready: ")),"a busy Pi passes: {reply:?}");
        } else {
            assert!(matches!(&reply,api::Outcome::Error(message) if message=="terminal_draft: Pi's prompt in Terminal already has \u{201c}half a thought\u{201d}. Clear it or send it there first."),"{reply:?}");
        }
        drop(pi);drop(peers);drop(listener);std::fs::remove_dir_all(&directory).unwrap();
    }
}

/// chat.limits.rows asks Pi's bridge `limits`, with `read` naming the extension to read, and answers what it reports,
/// kept plain (0.1.9 helper/harnesses/pi/src/harness.rs:615-624, limits.rs). A bridge that refuses it (0.1.9's bundled
/// one: "Unsupported Dispatch Pi operation") fails the call only: the chat shows no attention for it.
#[cfg(test)]
#[test]
fn limit_rows_ask_the_bridge_and_answer_its_plain_rows() {
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::time::{Duration,Instant};
    for refused in [false,true] {
        let directory=std::env::temp_dir().join(format!("pi-limits-{}-{refused}",std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let (_held,path)=crate::surface::socket(&directory.join("socket")).unwrap();
        let listener=UnixListener::bind(&path).unwrap();listener.set_nonblocking(true).unwrap();
        let helper=crate::parts::helper::Helper::fixture(false);
        let mut pi=Pi::new(&helper);
        let process=process::snapshot(std::process::id()).unwrap().process;
        let binding=crate::chat::Binding{chat:1,terminal:0,process:process.clone(),session:Some("session".into()),transcript:None,directory:"/".into()};
        let registration=Registration{session:"session".into(),token:"token".into(),socket:path.clone(),transcript:None,leaf:None,version:"extension-v2".into()};
        let found=Found{pane:0,owner:process.clone(),process,arguments:Vec::new(),directory:"/".into(),raw:Vec::new(),fallback:"/".into(),revision:0};
        pi.sessions.insert(1,Session{binding,registration:Some(registration),value:Default::default(),found,records:BTreeMap::new(),catalog:None,first:None,turns:Turns::default()});
        assert!(pi.call(7,&api::command::Chat::LimitsRows(api::ChatLimitRowsParams{chat:1,read:Some("sam-limits".into())}),0).unwrap(),"not asked");
        let (mut peers,mut requests,mut events)=(Vec::new(),Vec::new(),Vec::new());
        let until=Instant::now()+Duration::from_secs(5);
        while !events.iter().any(|event|matches!(event,crate::chat::Event::Reply{call:7,..})) {
            if let Ok((peer,_))=listener.accept(){peer.set_nonblocking(true).unwrap();peers.push((peer,Vec::new()));}
            for (peer,pending) in &mut peers {
                let mut bytes=[0;4096];
                match peer.read(&mut bytes){Ok(n)=>pending.extend_from_slice(&bytes[..n]),Err(e) if e.kind()==io::ErrorKind::WouldBlock=>{},Err(e)=>panic!("{e}")}
                let Some(end)=pending.iter().position(|b|*b==b'\n') else{continue};
                let request=super::json::read_with(&pending[..end],512).unwrap();pending.drain(..=end);
                let response=if refused {format!(r#"{{"id":"{}","ok":false,"error":"Unsupported Dispatch Pi operation"}}"#,text(&request,"id"))}
                    else {format!(r#"{{"id":"{}","ok":true,"sessionId":"session","source":"sam-limits","rows":[{{"label":"Weekly\u202e","detail":"resets Mon","value":"61%","used":60.6}},{{"label":"","value":"x"}}]}}"#,text(&request,"id"))};
                requests.push((text(&request,"method"),text(&request,"read")));
                peer.write_all((response+"\n").as_bytes()).unwrap();
            }
            events.extend(pi.step(0).unwrap());
            assert!(Instant::now()<until,"Pi limits did not finish");std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(requests,[("limits".to_owned(),"sam-limits".to_owned())]);
        let reply=events.iter().find_map(|event|match event{crate::chat::Event::Reply{call:7,outcome}=>Some(outcome.clone()),_=>None}).unwrap();
        if refused {
            assert!(matches!(&reply,api::Outcome::Error(message) if message=="Unsupported Dispatch Pi operation"),"{reply:?}");
        } else {
            let rows=match &reply{api::Outcome::Ok(bytes)=>api::ChatLimitRows::decode(bytes).unwrap(),other=>panic!("{other:?}")};
            assert_eq!(rows,api::ChatLimitRows{source:Some("sam-limits".into()),rows:vec![api::ChatLimitRow{label:"Weekly".into(),detail:"resets Mon".into(),value:"61%".into(),used:Some(61)}]});
        }
        assert!(!events.iter().any(|event|matches!(event,crate::chat::Event::Value{value,..} if value.attention.is_some())),"a refused limits read set the chat's attention");
        drop(pi);drop(peers);drop(listener);std::fs::remove_dir_all(&directory).unwrap();
    }
}

/// 0.1.9 pi bridge.test.rs:43: the session's totals reach the chat's usage beside the context; an older bridge sends
/// none, and a negative or missing counter is left out, not zero.
#[cfg(test)]
#[test]
fn session_totals_reach_chat_usage_beside_the_context_and_bad_counters_stay_unknown() {
    let helper=crate::parts::helper::Helper::fixture(false);
    let pi=Pi::new(&helper);
    let process=process::snapshot(std::process::id()).unwrap().process;
    let binding=crate::chat::Binding{chat:1,terminal:0,process:process.clone(),session:Some("session".into()),transcript:None,directory:"/".into()};
    let registration=Registration{session:"session".into(),token:"token".into(),socket:PathBuf::new(),transcript:None,leaf:None,version:"extension-v2".into()};
    let found=Found{pane:0,owner:process.clone(),process,arguments:Vec::new(),directory:"/".into(),raw:Vec::new(),fallback:"/".into(),revision:0};
    let mut session=Session{binding,registration:Some(registration),value:Default::default(),found,records:BTreeMap::new(),catalog:None,first:Some(String::new()),turns:Turns::default()};
    let mut usage=|fields:&str|{
        let state=Json::parse(&format!(r#"{{"sessionId":"session","leafId":null,"busy":false,"editor":""{fields}}}"#)).unwrap();
        Pi::state(&pi.attachments,&mut session,&state,&mut Vec::new()).unwrap();session.value.usage.clone()
    };
    let got=usage(r#","usage":{"tokens":5400,"contextWindow":200000},"totals":{"input":1234,"output":567.0,"cacheRead":90000,"cacheWrite":800,"cost":0.0421,"subscription":true}"#).unwrap();
    assert_eq!((got.input,got.output,got.last,got.window,got.cost_usd,got.subscription),(Some(1234),Some(567),Some(5400),Some(200_000),Some(0.0421),Some(true)));
    let old=usage(r#","usage":{"tokens":10,"contextWindow":100},"totals":{"input":-1,"cost":-2}"#).unwrap();
    assert_eq!((old.input,old.cost_usd,old.subscription,old.last),(None,None,None,Some(10)));
    assert_eq!(usage(""),None);
    let zeros=usage(r#","totals":{"input":0,"output":1.6,"cost":0,"subscription":false}"#).unwrap();
    assert_eq!((zeros.input,zeros.output,zeros.cost_usd,zeros.subscription),(Some(0),Some(2),Some(0.0),None));
    assert_eq!(usage(r#","usage":{},"totals":{"input":-1,"subscription":false}"#),None);
}

/// A transcript change asks the live Pi for its state, once while one is asked, and its answer is the chat's value
/// (upstream helper/harnesses/pi/src/transcript.rs:59-99).
#[cfg(test)]
#[test]
fn a_transcript_change_asks_pi_for_its_state_once() {
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::time::{Duration,Instant};
    let directory=std::env::temp_dir().join(format!("pi-refresh-{}",std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let (_held,path)=crate::surface::socket(&directory.join("socket")).unwrap();
    let listener=UnixListener::bind(&path).unwrap();listener.set_nonblocking(true).unwrap();
    let helper=crate::parts::helper::Helper::fixture(false);
    let mut pi=Pi::new(&helper);
    let process=process::snapshot(std::process::id()).unwrap().process;
    let binding=crate::chat::Binding{chat:1,terminal:0,process:process.clone(),session:Some("session".into()),transcript:None,directory:"/".into()};
    let registration=Registration{session:"session".into(),token:"token".into(),socket:path.clone(),transcript:None,leaf:None,version:"extension-v2".into()};
    let found=Found{pane:0,owner:process.clone(),process,arguments:Vec::new(),directory:"/".into(),raw:Vec::new(),fallback:"/".into(),revision:0};
    pi.sessions.insert(1,Session{binding,registration:Some(registration),value:api::ChatValue{busy:false,..Default::default()},found,records:BTreeMap::new(),catalog:None,first:None,turns:Turns::default()});
    assert!(!pi.refresh_state(2,0).unwrap(),"no live Pi: the page shows as read");
    assert!(pi.refresh_state(1,0).unwrap());assert!(pi.refresh_state(1,0).unwrap());
    let (mut peers,mut methods,mut events)=(Vec::new(),Vec::new(),Vec::new());
    let until=Instant::now()+Duration::from_secs(5);
    while !events.iter().any(|event|matches!(event,crate::chat::Event::Value{..})) {
        if let Ok((peer,_))=listener.accept(){peer.set_nonblocking(true).unwrap();peers.push((peer,Vec::new()));}
        for (peer,pending) in &mut peers {
            let mut bytes=[0;4096];
            match peer.read(&mut bytes){Ok(n)=>pending.extend_from_slice(&bytes[..n]),Err(e) if e.kind()==io::ErrorKind::WouldBlock=>{},Err(e)=>panic!("{e}")}
            let Some(end)=pending.iter().position(|b|*b==b'\n') else{continue};
            let request=super::json::read_with(&pending[..end],512).unwrap();pending.drain(..=end);methods.push(text(&request,"method"));
            let state=Json::Object(vec![("sessionId".into(),Json::Text("session".into())),("leafId".into(),Json::Text("turn".into())),("busy".into(),Json::Bool(true)),("editor".into(),Json::Text(String::new()))]);
            let response=Json::Object(vec![("id".into(),request.get("id").unwrap().clone()),("ok".into(),Json::Bool(true)),("sessionId".into(),Json::Text("session".into())),("state".into(),state)]);
            peer.write_all((response.write()+"\n").as_bytes()).unwrap();
        }
        events.extend(pi.step(0).unwrap());
        assert!(Instant::now()<until,"Pi state did not arrive");std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(methods,["state"],"one state request while one is asked");
    assert!(events.iter().all(|event|!matches!(event,crate::chat::Event::Reply{..})),"a refresh answers no call");
    assert!(matches!(events.iter().find(|e|matches!(e,crate::chat::Event::Value{..})),Some(crate::chat::Event::Value{value,..}) if value.busy&&value.leaf.as_deref()==Some("turn")));
    drop(pi);drop(peers);drop(listener);std::fs::remove_dir_all(&directory).unwrap();
}

/// Pi removes its socket as it quits, which can be after discovery saw it and before the subscription connects
/// (PiChatIntegrationTests testTmuxPiChatTransport: "No such file or directory (os error 2)" became the chat's
/// Terminal attention after /quit). A socket that is gone is not a live Pi, nor a failure to show: the session is not
/// owned, and discovery's next look binds it again or sees Pi gone.
#[cfg(test)]
#[test]
fn a_pi_whose_socket_went_before_its_subscription_is_not_live_nor_failed() {
    let directory=std::env::temp_dir().join(format!("pi-gone-{}",std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    // Where the socket was: a short address for it, nothing there.
    let (_held,path)=crate::surface::socket(&directory.join("socket")).unwrap();
    let helper=crate::parts::helper::Helper::fixture(false);
    let mut pi=Pi::new(&helper);
    let process=process::snapshot(std::process::id()).unwrap().process;
    let binding=crate::chat::Binding{chat:1,terminal:0,process:process.clone(),session:Some("session".into()),transcript:None,directory:"/".into()};
    let registration=Registration{session:"session".into(),token:"token".into(),socket:path,transcript:None,leaf:None,version:"extension-v2".into()};
    let found=Found{pane:0,owner:process.clone(),process,arguments:Vec::new(),directory:"/".into(),raw:Vec::new(),fallback:"/".into(),revision:0};
    pi.sessions.insert(1,Session{binding,registration:Some(registration),value:api::ChatValue::default(),found,records:BTreeMap::new(),catalog:None,first:None,turns:Turns::default()});
    let subscribed=pi.subscribe(1,0).map_err(|error|error.to_string());
    let owned=pi.owned(1);
    std::fs::remove_dir_all(&directory).unwrap();
    assert_eq!((subscribed,owned),(Ok(()),false));
}

#[derive(Clone)]
struct Registration {
    session:String,token:String,socket:PathBuf,transcript:Option<PathBuf>,leaf:Option<String>,version:String,
}
#[derive(Clone)]
pub(super) struct Found {
    pub pane:u16,pub owner:api::SshProcess,pub process:api::SshProcess,arguments:Vec<String>,pub directory:PathBuf,raw:Vec<u8>,fallback:PathBuf,revision:u64,
}

fn prefix(process:&api::SshProcess)->Option<usize> {
    Path::new(&process.executable).file_name().and_then(|n|n.to_str()).and_then(named)
}
/// How many leading arguments a program of this file name takes before Pi's own: Pi itself, or the runtime that runs
/// its script. Discovery reads only panes running one (a foreground program's name is its executable's file name).
fn named(name:&str)->Option<usize> {
    match name {"pi"|"pi.exe"=>Some(1),"node"|"node.exe"|"bun"|"bun.exe"=>Some(2),_=>None}
}
fn script(invoked:&str,resolved:&str)->bool {
    Path::new(invoked).file_name().is_some_and(|name|name=="pi")
        ||resolved.ends_with("/pi-coding-agent/dist/cli.js")||resolved.ends_with("/pi-coding-agent/dist/bundle/cli.js")
}
fn interactive(arguments:&[String])->bool {
    let Some(first)=arguments.first()else{return false};
    let options=if Path::new(first).file_name().is_some_and(|n|n=="pi"||n=="pi.exe") {
        if first=="pi"&&arguments[1..].iter().all(String::is_empty){return true}
        &arguments[1..]
    }else{
        if !arguments.get(1).is_some_and(|p|script(p,p)){return false}
        &arguments[2..]
    };
    if options.first().is_some_and(|s|["install","remove","update","list","config","auth","login","logout","server","client"].contains(&s.as_str())){return false}
    let mut skip=false;
    for (i,argument) in options.iter().enumerate() {
        if skip{skip=false;continue}if argument=="--"{break}
        if ["--print","-p","--help","-h","--version","-v","--export","--list-models"].contains(&argument.as_str())
            ||["--print=","--mode=rpc","--mode=json"].iter().any(|p|argument.starts_with(p)){return false}
        if argument=="--mode"&&options.get(i+1).is_some_and(|s|["rpc","json"].contains(&s.as_str())){return false}
        skip=["--mode","--provider","--model","--api-key","--system-prompt","--append-system-prompt","--name","-n","--session","--session-id","--fork","--session-dir","--models","--tools","-t","--exclude-tools","-xt","--thinking","--extension","-e","--skill","--prompt-template","--theme","--use-theme","--tui-mode"].contains(&argument.as_str());
    }
    true
}
fn home(environment:&BTreeMap<String,String>,fallback:&Path)->io::Result<PathBuf> {
    let home=environment.get("HOME").map(String::as_str).unwrap_or(fallback.to_str().ok_or_else(invalid)?);
    let configured=environment.get("PI_CODING_AGENT_DIR").map(String::as_str).unwrap_or("");
    let directory=if configured.is_empty(){PathBuf::from(home).join(".pi/agent")}
        else if configured=="~"{home.into()}else if let Some(rest)=configured.strip_prefix("~/"){PathBuf::from(home).join(rest)}else{configured.into()};
    if !directory.is_absolute()||directory.as_os_str().len()>=4096||directory.as_os_str().as_encoded_bytes().contains(&0){return Err(invalid())}Ok(directory)
}
fn private(metadata:View<'_>,uid:u32,kind:u32)->io::Result<()> {
    let fields=metadata.array().ok_or_else(invalid)?.collect::<Vec<_>>();
    if fields.len()!=9||fields[..5].iter().any(|v|v.unsigned().is_none())||fields[5..].iter().any(|v|v.signed().is_none())||fields[2].unsigned()!=Some(uid.into())
        ||fields[4].unsigned().is_none_or(|mode|mode&0o170000!=u64::from(kind)||mode&0o077!=0){return Err(io::ErrorKind::PermissionDenied.into())}Ok(())
}
impl Found {
fn candidate(&self)->io::Result<bool>{
 let input=value::read(&self.raw)?;let row=value::view(&input);
 let missing=row.get("error").and_then(View::bytes).map(crate::value::failure).transpose()?.is_some_and(|error|error.kind()==io::ErrorKind::NotFound);
 if !missing{return Ok(false)}
 Ok(match prefix(&self.process){Some(1)=>true,Some(2)=>self.arguments.get(1).is_some_and(|invoked|row.get("resolved").and_then(View::bytes).and_then(|v|std::str::from_utf8(v).ok()).is_some_and(|resolved|script(invoked,resolved))),_=>false})
}
fn registration(&self)->io::Result<Registration> {
    let input=value::read(&self.raw)?;let row=value::view(&input);
    let (process,arguments,fallback)=(&self.process,&self.arguments,self.fallback.as_path());
    let bytes=|key|row.get(key).and_then(View::bytes).ok_or_else(invalid);
    let (before,domain,_,birth)=process::registration::read(bytes("facts")?,process)?;
    if process::decode(bytes("process_after")?)?!=before{return Err(invalid())}
    let environment=row.get("environment").and_then(View::array).ok_or_else(invalid)?.collect::<Vec<_>>();
    if environment.len()!=NAMES.len(){return Err(invalid())}
    let environment=NAMES.iter().zip(environment).filter(|(_,v)|!v.is_null()).map(|(name,v)|Ok(((*name).to_owned(),v.string().ok_or_else(invalid)?.to_owned()))).collect::<io::Result<BTreeMap<_,_>>>()?;
    let directory=home(&environment,fallback)?;
    if bytes("path")?!=directory.join("dispatch/sessions").join(format!("{}.json",process.pid)).as_os_str().as_encoded_bytes(){return Err(invalid())}
    for (key,kind) in [("directory",0o040000),("socket_directory",0o040000),("socket",0o140000)] {
        private(row.get(key).ok_or_else(invalid)?,before.uid,kind)?;
    }
    let metadata=value::read(bytes("before")?)?;let metadata=value::view(&metadata);
    private(metadata,before.uid,0o100000)?;
    if bytes("before")?!=bytes("after")?
        ||row.get("links").and_then(View::unsigned).is_none_or(|n|n>1){return Err(invalid())}
    let data=bytes("data")?;
    if data.len()>65_536||metadata.array().and_then(|mut a|a.nth(3)).and_then(View::unsigned)!=Some(data.len() as u64){return Err(invalid())}
    let root=super::json::read_with(data,512)?;
    let number=|v:&Json|match v{Json::Number(n)=>Some(*n as f64),Json::Decimal(n)=>n.parse().ok(),_=>None};
    let start=root.get("startedAt").and_then(number).ok_or_else(invalid)?/1000.0;
    let tolerance=if domain.starts_with("linux:"){1.0}else{0.0};
    let session=root.get("sessionId").and_then(Json::text).filter(|s|super::hooks::uuid(s)).ok_or_else(invalid)?;
    let token=root.get("token").and_then(Json::text).filter(|s|super::hooks::uuid(s)).ok_or_else(invalid)?;
    let socket=root.get("socket").and_then(Json::text).ok_or_else(invalid)?;
    if root.get("protocol").and_then(Json::number)!=Some(1)||root.get("pid").and_then(Json::number)!=Some(process.pid.into())
        ||!start.is_finite()||start<birth-tolerance||start>=birth+5.0||socket.len()>=104||socket.contains('\0')
        ||socket!=format!("/tmp/dispatch-pi-{}/{}-{token}.sock",before.uid,process.pid)
        ||root.get("busy").and_then(|v|boolean(v)).is_none(){return Err(invalid())}
    if prefix(process)==Some(2)&&let Some(invoked)=arguments.get(1).filter(|s|!s.is_empty()) {
        let resolved=std::str::from_utf8(bytes("resolved")?).map_err(|_|invalid())?;
        if !script(invoked,resolved){return Err(io::ErrorKind::PermissionDenied.into())}
    }
    let optional=|key:&str,limit:usize,absolute:bool|->io::Result<Option<String>> {
        match root.get(key) {
            Some(Json::Null)=>Ok(None),Some(Json::Text(s)) if !s.contains('\0')&&s.len()<limit&&if absolute{s.starts_with('/')}else{!s.is_empty()&&!s.chars().any(char::is_control)}=>Ok(Some(s.clone())),_=>Err(invalid()),
        }
    };
    Ok(Registration{session:session.into(),token:token.into(),socket:socket.into(),transcript:optional("transcriptPath",4096,true)?.map(PathBuf::from),leaf:optional("leafId",129,false)?,version:root.get("version").and_then(Json::text).unwrap_or("unknown").into()})
}
}

struct Discovery {
    worker:discovery::worker::Worker,native:std::rc::Rc<std::cell::RefCell<crate::native::Native>>,home:PathBuf,revision:u64,sealed:bool,scanned:discovery::Scanned,
    /// The running Pis without a readable registration, by pid, and how often each was looked at; when the next look is.
    looks:BTreeMap<u32,u8>,retry:Option<u64>,
}

enum Effect { Probe(Found),Subscribe,State,Send(String),Prompt,Stop,Command(String),Model,Answer,Catalog(Option<String>),Limits }
struct Admission {
    id:u64,process:api::SshProcess,registration:Registration,chat:u32,call:Option<u64>,effect:Effect,tape:crate::tape::Tape,now:u64,
}
struct Connection {
    channel:crate::channel::Channel,process:api::SshProcess,registration:Registration,chat:u32,call:Option<u64>,
    effect:Effect,lines:super::json::Lines,deadline:Option<u64>,verified:bool,written:bool,closed:bool,id:u64,request:Vec<u8>,
}
impl Connection {
    fn new(admission:Admission)->io::Result<Self> {
        let Admission{id,process,registration,chat,call,effect,tape,now}=admission;
        let wait=match effect{Effect::Probe(_)=>1000,Effect::Limits=>6000,_=>4000};
        let channel=crate::channel::Channel::connect(crate::channel::socket::Address::Unix(registration.socket.clone()),tape,format!("chat/pi/{id}"))?;
        Ok(Self{channel,process,registration,chat,call,effect,lines:super::json::Lines::strict(LIMIT),deadline:Some(now.saturating_add(wait)),verified:false,written:false,closed:false,id,request:Vec::new()})
    }
    fn close(&mut self)->io::Result<()>{self.closed=true;self.deadline=None;self.channel.begin_close()}
    /// Its pending call, answered once with `reason`.
    fn failed(&mut self,reason:&str)->Option<crate::chat::Event>{
        let call=self.call.take()?;
        Some(crate::chat::Event::Reply{call,outcome:if matches!(self.effect,Effect::State|Effect::Limits){api::Outcome::Error(reason.into())}else{api::Outcome::Ok(api::ChatSent{written:false,uncertain:self.written&&!matches!(self.effect,Effect::Send(_)),reason:Some(reason.into())}.encoded())}})
    }
}
/// How many more times a running Pi without a readable registration is looked at, and how long (ms) after the first look;
/// each next one waits twice as long (about 13 s in all).
const LOOKS:u8=6;const LOOK:u64=200;
impl Discovery {
    fn new(helper:&crate::parts::helper::Helper)->Self{Self{worker:discovery::worker::Worker::paced(helper.tape(),"chat/pi/discovery".into()),native:helper.native(),home:helper.home(),revision:0,sealed:false,scanned:Default::default(),looks:BTreeMap::new(),retry:None}}
    fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.worker.descriptors()}
    fn refresh(&mut self)->io::Result<()>{self.revision=self.revision.checked_add(1).ok_or_else(invalid)?;Ok(())}
    fn close(&mut self){self.worker.close();self.scanned=Default::default();self.looks.clear();self.retry=None;}
    fn deadline(&self)->Option<u64>{self.worker.deadline().into_iter().chain(self.retry).min()}
    fn seal(&mut self){self.sealed=true;self.close()}
    fn finished(&mut self)->io::Result<bool>{self.worker.finished()}
    fn step(&mut self,allowed:bool,known:&[Found],now:u64)->io::Result<Option<(Vec<Found>,Vec<api::SshProcess>)>> {
        self.worker.at(now);
        let allowed=allowed&&!self.sealed;
        if self.retry.is_some_and(|at|now>=at){self.retry=None;self.refresh()?;}
        if !allowed{self.close()}else if !self.worker.resume()?{return Ok(None)}
        let query=||value::map(vec![("panes",value::bytes(&discovery::panes(&self.native.borrow(),|program|named(&program.name).is_some()))),("home",value::bytes(self.home.as_os_str().as_encoded_bytes())),("revision",value::unsigned(self.revision)),("known",value::list(known.iter().map(|found|value::map(vec![("pane",value::unsigned(found.pane.into())),("owner",value::bytes(&found.owner.encoded())),("process",value::bytes(&found.process.encoded())),("arguments",value::list(found.arguments.iter().map(|s|value::text(s)).collect())),("directory",value::bytes(found.directory.as_os_str().as_encoded_bytes()))])).collect()))]).encoded();
        let complete=self.worker.step_with(query,|query,stop|{
            let query=value::read(query)?;let query=value::view(&query);
            let panes=query.get("panes").and_then(View::bytes).ok_or_else(invalid)?;
            let fallback=PathBuf::from(std::ffi::OsString::from_vec(query.get("home").and_then(View::bytes).ok_or_else(invalid)?.to_vec()));
            let processes=discovery::scan(panes,&NAMES,stop)?;
            let mut found=discovery::found(&processes,panes,&NAMES,|p|prefix(p).is_some(),interactive)?.into_iter().map(|f|(f.process.pid,f)).collect::<BTreeMap<_,_>>();
            let known=query.get("known").and_then(View::array).ok_or_else(invalid)?.collect::<Vec<_>>();
            for row in &known {
                let bytes=|key|row.get(key).and_then(View::bytes).ok_or_else(invalid);
                let process=api::SshProcess::decode(bytes("process")?).ok_or_else(invalid)?;
                found.entry(process.pid).or_insert(discovery::Found{pane:row.get("pane").and_then(View::unsigned).and_then(|n|n.try_into().ok()).ok_or_else(invalid)?,owner:api::SshProcess::decode(bytes("owner")?).ok_or_else(invalid)?,process,arguments:row.get("arguments").and_then(View::array).ok_or_else(invalid)?.map(|v|v.string().map(str::to_owned).ok_or_else(invalid)).collect::<io::Result<_>>()?,directory:PathBuf::from(std::ffi::OsString::from_vec(bytes("directory")?.to_vec())),environment:BTreeMap::new(),chain:Vec::new()});
            }
            let mut rows=Vec::new();
            for found in found.values() {
                if stop.load(std::sync::atomic::Ordering::Acquire){break}
                let mut resolved=Vec::new();
                let observed=(||->io::Result<_>{
                    if prefix(&found.process)==Some(2)&&let Some(invoked)=found.arguments.get(1).filter(|s|!s.is_empty()){resolved=std::fs::canonicalize(invoked)?.as_os_str().as_encoded_bytes().to_vec();}
                    let environment=process::environment(&found.process,&NAMES)?;
                    let home=home(&environment,&fallback)?;
                    let path=home.join("dispatch/sessions").join(format!("{}.json",found.process.pid));
                    let facts=process::registration::observe(&found.process)?;
                    let directory=std::fs::symlink_metadata(path.parent().ok_or_else(invalid)?)?;
                    let file=std::fs::File::options().read(true).custom_flags(super::write::native::O_NOFOLLOW|super::write::native::O_NONBLOCK|super::write::native::O_CLOEXEC).open(&path)?;
                    let before=file.metadata()?;if !before.is_file(){return Err(invalid())}
                    let mut data=Vec::new();(&file).take(65_537).read_to_end(&mut data)?;if data.len()>65_536{return Err(invalid())}
                    let after=file.metadata()?;
                    // The path comes from native JSON. Preserve those bytes and all lstat facts; policy runs after Tape.
                    let root=super::json::read_with(&data,512)?;
                    let socket=PathBuf::from(root.get("socket").and_then(Json::text).ok_or_else(invalid)?);
                    let socket_directory=std::fs::symlink_metadata(socket.parent().ok_or_else(invalid)?)?;
                    let socket_metadata=std::fs::symlink_metadata(&socket)?;
                    let process_after=process::snapshot(found.process.pid)?;
                    Ok(value::map(vec![("facts",value::bytes(&facts)),("environment",value::list(NAMES.iter().map(|name|environment.get(*name).map_or_else(value::null,|s|value::text(s))).collect())),("path",value::bytes(path.as_os_str().as_encoded_bytes())),("directory",process::registration::metadata(&directory)),("before",value::bytes(&process::registration::metadata(&before).encoded())),("after",value::bytes(&process::registration::metadata(&after).encoded())),("links",value::unsigned(before.nlink())),("data",value::bytes(&data)),("socket_directory",process::registration::metadata(&socket_directory)),("socket",process::registration::metadata(&socket_metadata)),("resolved",value::bytes(&resolved)),("process_after",value::bytes(&process::encode(&process_after)))]))
                })();
                rows.push(value::map(vec![("pane",value::unsigned(found.pane.into())),("owner",value::bytes(&found.owner.encoded())),("process",value::bytes(&found.process.encoded())),("arguments",value::list(found.arguments.iter().map(|s|value::text(s)).collect())),("directory",value::bytes(found.directory.as_os_str().as_encoded_bytes())),("value",value::bytes(&match observed{Ok(v)=>v,Err(error)=>value::map(vec![("error",value::bytes(&value::error(&error))),("resolved",value::bytes(&resolved))])}.encoded()))]));
            }
            let expected=value::list(known.iter().map(|row|row.get("process").and_then(View::bytes).map(value::bytes).ok_or_else(invalid)).collect::<io::Result<_>>()?).encoded();
            Ok(value::map(vec![("processes",value::bytes(&processes)),("registrations",value::list(rows)),("alive",value::bytes(&discovery::observe(&expected)?))]).encoded())
        })?;
        let Some((query,bytes))=complete else{return Ok(None)};
        let query=value::read(&query)?;let query=value::view(&query);let output=value::read(&bytes)?;let output=value::view(&output);
        self.scanned.observe(query.get("panes").and_then(View::bytes).ok_or_else(invalid)?)?;
        let expected=value::list(query.get("known").and_then(View::array).ok_or_else(invalid)?.map(|row|row.get("process").and_then(View::bytes).map(value::bytes).ok_or_else(invalid)).collect::<io::Result<_>>()?).encoded();
        let ended=discovery::ended(&expected,output.get("alive").and_then(View::bytes).ok_or_else(invalid)?)?;
        let fallback=PathBuf::from(std::ffi::OsString::from_vec(query.get("home").and_then(View::bytes).ok_or_else(invalid)?.to_vec()));
        let panes=query.get("panes").and_then(View::bytes).ok_or_else(invalid)?;
        let mut authority=discovery::found(output.get("processes").and_then(View::bytes).ok_or_else(invalid)?,panes,&NAMES,|p|prefix(p).is_some(),interactive)?.into_iter().map(|f|((f.pane,f.process.pid),f)).collect::<BTreeMap<_,_>>();
        for known in known {
            if !ended.contains(&known.process){authority.entry((known.pane,known.process.pid)).or_insert(discovery::Found{pane:known.pane,owner:known.owner.clone(),process:known.process.clone(),arguments:known.arguments.clone(),directory:known.directory.clone(),environment:BTreeMap::new(),chain:Vec::new()});}
        }
        let mut found=Vec::new();
        for row in output.get("registrations").and_then(View::array).ok_or_else(invalid)? {
            let checked=(||->io::Result<_>{
                let bytes=|key|row.get(key).and_then(View::bytes).ok_or_else(invalid);
                let process=api::SshProcess::decode(bytes("process")?).ok_or_else(invalid)?;
                if ended.contains(&process){return Err(io::ErrorKind::NotFound.into())}
                let owner=api::SshProcess::decode(bytes("owner")?).ok_or_else(invalid)?;
                let pane=row.get("pane").and_then(View::unsigned).and_then(|n|n.try_into().ok()).ok_or_else(invalid)?;
                if self.native.borrow().panes.get(&pane).is_none_or(|p|p.pid()!=Some(owner.pid)||(!p.owned()&&p.identity.as_ref()!=Some(&owner))){return Err(io::ErrorKind::PermissionDenied.into())}
                let arguments=row.get("arguments").and_then(View::array).ok_or_else(invalid)?.map(|v|v.string().map(str::to_owned).ok_or_else(invalid)).collect::<io::Result<Vec<_>>>()?;
                let directory=PathBuf::from(std::ffi::OsString::from_vec(bytes("directory")?.to_vec()));
                let expected=authority.get(&(pane,process.pid)).ok_or(io::ErrorKind::PermissionDenied)?;
                if (owner.clone(),process.clone(),arguments.clone(),directory.clone())!=(expected.owner.clone(),expected.process.clone(),expected.arguments.clone(),expected.directory.clone()){return Err(io::ErrorKind::PermissionDenied.into())}
                Ok(Found{pane,owner,process,arguments,directory,raw:bytes("value")?.to_vec(),fallback:fallback.clone(),revision:query.get("revision").and_then(View::unsigned).ok_or_else(invalid)?})
            })();
            if let Ok(value)=checked{found.push(value)}
        }
        // Pi registers itself once it has started, and a read can meet that, or the process as it changes. Nothing else
        // would look again at a Pi that waits quietly at its prompt, and its chat never came: so it is looked at a few
        // more times, less often each time. One without the extension never registers.
        let looks=std::mem::take(&mut self.looks);
        self.looks=authority.values().filter(|p|!found.iter().any(|f|f.process==p.process&&f.registration().is_ok()))
            .map(|p|(p.process.pid,looks.get(&p.process.pid).copied().unwrap_or(0).saturating_add(1))).collect();
        self.retry=self.looks.values().filter(|&&looks|looks<=LOOKS).min().map(|looks|now.saturating_add(LOOK<<(looks-1)));
        Ok(Some((found,ended)))
    }
}

/// `first`: the session's first prompt (`first_prompt`), the title of a session without a name, read once.
struct Session {binding:crate::chat::Binding,registration:Option<Registration>,value:api::ChatValue,found:Found,records:BTreeMap<String,chat::Item>,catalog:Option<api::ChatCatalog>,first:Option<String>,turns:Turns}
impl Session {fn registered(&self)->io::Result<&Registration>{self.registration.as_ref().ok_or(io::ErrorKind::NotConnected.into())}}
pub(super) struct Pi {
    discovery:Discovery,tape:crate::tape::Tape,policy:crate::parts::permission::Grants,attachments:PathBuf,
    sessions:BTreeMap<u32,Session>,connections:BTreeMap<u64,Connection>,serial:u64,closing:bool,
}
impl Pi {
    pub fn new(helper:&crate::parts::helper::Helper)->Self{Self{discovery:Discovery::new(helper),tape:helper.tape(),policy:helper.policy(),attachments:super::attachments::root(&helper.storage()),sessions:BTreeMap::new(),connections:BTreeMap::new(),serial:0,closing:false}}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.discovery.descriptors().into_iter().chain(self.connections.values().flat_map(|c|c.channel.descriptors())).collect()}
    pub fn deadline(&self)->Option<u64>{self.connections.values().filter_map(|c|c.deadline).chain(self.discovery.deadline()).min()}
    pub fn discover(&mut self,allowed:bool,now:u64)->io::Result<Option<(Vec<Found>,Vec<api::SshProcess>)>>{
        self.discovery.step(allowed&&!self.closing,&self.sessions.values().map(|s|s.found.clone()).collect::<Vec<_>>(),now)
    }
    pub fn scanned(&self,pane:u16,owner:u32,generation:u64)->bool{self.discovery.scanned.contains(pane,owner,generation)}
    pub fn registration(found:&Found)->io::Result<Option<(String,Option<PathBuf>)>>{match found.registration(){Ok(registration)=>Ok(Some((registration.session,registration.transcript))),Err(_)if found.candidate()?=>Ok(None),Err(error)=>Err(error)}}
    pub fn refresh(&mut self)->io::Result<()>{self.discovery.refresh()}
    /// A live session's transcript changed: ask Pi for its state, once at a time (upstream 
    /// helper/harnesses/pi/src/transcript.rs:59-99). False when Pi is not live here: the page shows as it is.
    pub fn refresh_state(&mut self,chat:u32,now:u64)->io::Result<bool>{
        if !self.owned(chat){return Ok(false)}
        if !self.connections.values().any(|c|c.chat==chat&&matches!(c.effect,Effect::State)&&c.call.is_none()&&!c.closed){self.request(chat,None,Effect::State,"state",Vec::new(),now)?;}
        Ok(true)
    }
    pub fn owned(&self,chat:u32)->bool{!self.closing&&self.sessions.get(&chat).is_some_and(|session|session.registration.is_some())}
    pub fn bind(&mut self,binding:crate::chat::Binding,mut value:api::ChatValue,found:Found,enabled:bool,now:u64)->io::Result<()> {
        if !enabled||Self::registration(&found)?.is_none(){
            for connection in self.connections.values_mut().filter(|c|c.chat==binding.chat){connection.close()?;}
            self.sessions.insert(binding.chat,Session{binding,registration:None,value,found,records:BTreeMap::new(),catalog:None,first:None,turns:Turns::default()});return Ok(())
        }
        let registration=found.registration()?;
        if let Some(session)=self.sessions.get_mut(&binding.chat){
            if session.binding!=binding{return Err(io::ErrorKind::PermissionDenied.into())}
            if session.registration.as_ref().is_some_and(|r|r.token==registration.token)&&self.connections.values().any(|c|c.chat==binding.chat&&matches!(c.effect,Effect::Subscribe)&&!c.closed){session.found=found;return Ok(())}
        }
        value.busy=true;value.version=Some(registration.version.clone());value.leaf=registration.leaf.clone();
        let chat=binding.chat;
        self.sessions.insert(chat,Session{binding,registration:Some(registration),value,found,records:BTreeMap::new(),catalog:None,first:None,turns:Turns::default()});
        self.subscribe(chat,now)
    }
    /// The bound session's event stream. A socket gone since discovery looked (Pi quitting) is no live Pi and no
    /// failure: the session is not owned, and the next look binds it again or sees Pi gone.
    fn subscribe(&mut self,chat:u32,now:u64)->io::Result<()>{
        match self.request(chat,None,Effect::Subscribe,"subscribe",Vec::new(),now) {
            Err(error) if error.kind()==io::ErrorKind::NotFound=>{if let Some(session)=self.sessions.get_mut(&chat){session.registration=None;}Ok(())},
            subscribed=>subscribed,
        }
    }
    fn request(&mut self,chat:u32,call:Option<u64>,effect:Effect,method:&str,fields:Vec<(&str,Json)>,now:u64)->io::Result<()> {
        if self.closing{return Err(io::ErrorKind::BrokenPipe.into())}
        let session=self.sessions.get(&chat).ok_or(io::ErrorKind::NotFound)?;
        require_events(&session.registered()?.version, method)?;
        self.serial=self.serial.checked_add(1).ok_or_else(invalid)?;
        let id=self.serial;
        let mut request=vec![("id",Json::Text(id.to_string())),("sessionId",Json::Text(session.registered()?.session.clone())),("token",Json::Text(session.registered()?.token.clone())),("method",Json::Text(method.into()))];request.extend(fields);
        let request=Json::Object(request.into_iter().map(|(k,v)|(k.into(),v)).collect()).write()+"\n";
        let mut connection=Connection::new(Admission{id,process:session.binding.process.clone(),registration:session.registered()?.clone(),chat,call,effect,tape:self.tape.clone(),now})?;
        connection.request=request.into_bytes();connection.id=id;
        self.connections.insert(id,connection);Ok(())
    }
    pub fn call(&mut self,id:u64,command:&api::command::Chat,now:u64)->io::Result<bool>{
        use api::command::Chat;
        let chat=match command{Chat::Get(p)|Chat::Stop(p)=>p.chat,Chat::Send(p)=>p.chat,Chat::Model(p)=>p.chat,Chat::Answer(p)=>p.chat,Chat::LimitsRows(p)=>p.chat,_=>return Ok(false)};
        if !self.sessions.contains_key(&chat){return Ok(false)}
        if !crate::parts::permission::permits(&self.policy,crate::parts::permission::required(if matches!(command,Chat::Get(_)|Chat::LimitsRows(_)){"chat.open"}else{"chat.send"})){return Err(io::ErrorKind::PermissionDenied.into())}
        let (effect,method,fields)=match command {
            Chat::Get(_)=>(Effect::State,"state",Vec::new()),
            // 0.1.9 helper/harnesses/pi/src/harness.rs:615-624: the bridge's `limits`, `read` naming the extension.
            Chat::LimitsRows(p)=>(Effect::Limits,"limits",p.read.iter().map(|name|("read",Json::Text(name.clone()))).collect()),Chat::Stop(_)=>(Effect::Stop,"abort",Vec::new()),
            Chat::Send(p) if p.attachments.is_empty()=>(Effect::Send(p.text.clone()),"state",Vec::new()),
            Chat::Model(p)=>{let (provider,model)=p.model.split_once('/').ok_or_else(invalid)?;(Effect::Model,"configure",vec![("provider",Json::Text(provider.into())),("model",Json::Text(model.into())),("effort",Json::Text(p.effort.clone().or_else(||self.sessions[&chat].value.effort.clone()).unwrap_or_else(||"off".into())))])},
            Chat::Answer(p)=>{let answers=p.answers.iter().map(|answer|Json::Object(vec![("id".into(),Json::Text(answer.question.clone())),("value".into(),match &answer.reply{api::ChatReply::Options(p)=>Json::List(p.indices.iter().map(|n|Json::Number((*n).into())).collect()),api::ChatReply::Text(p)=>Json::Text(p.text.clone()),_=>Json::Null})])).collect();(Effect::Answer,"answer",vec![("interaction",Json::Text(p.interaction.clone())),("answers",Json::List(answers))])},
            _=>return Ok(false),
        };
        self.request(chat,Some(id),effect,method,fields,now)?;Ok(true)
    }
    pub fn catalog_open(&mut self,chat:u32,now:u64)->io::Result<bool>{
        if !self.sessions.contains_key(&chat){return Ok(false)}
        if !self.connections.values().any(|c|c.chat==chat&&matches!(c.effect,Effect::Catalog(_))&&!c.closed){self.request(chat,None,Effect::Catalog(None),"models",Vec::new(),now)?;}
        Ok(true)
    }
    pub fn catalog(&self,chat:u32,model:Option<&str>)->Option<api::ChatCatalog>{
        let session=self.sessions.get(&chat)?;let mut catalog=session.catalog.clone()?;
        if let Some(model)=model {match catalog.models.iter().find(|m|m.choice.id==model){Some(m)=>{catalog.efforts=m.efforts.clone();catalog.default=m.default.clone();catalog.current=session.value.effort.clone();},None=>catalog.error=Some("The selected Pi model is unavailable.".into())}}
        Some(catalog)
    }
    #[cfg(test)]
    pub(super) fn __closing(&mut self,id:u64,chat:u32,call:u64,channel:crate::channel::Channel){
        let registration=Registration{session:String::new(),token:String::new(),socket:PathBuf::new(),transcript:None,leaf:None,version:String::new()};
        self.connections.insert(id,Connection{channel,process:Default::default(),registration,chat,call:Some(call),effect:Effect::State,lines:super::json::Lines::strict(LIMIT),deadline:None,verified:true,written:false,closed:true,id,request:Vec::new()});
    }
    pub fn seal(&mut self){self.closing=true;self.discovery.seal()}
    pub fn pause(&mut self)->io::Result<bool>{
        for session in self.sessions.values_mut(){session.registration=None;session.value.setup=Some(SETUP.into());session.value.busy=false;session.value.interactions.clear();}
        self.discovery.close();let mut done=self.discovery.finished()?;
        for connection in self.connections.values_mut(){connection.close()?;let joined=connection.channel.finished()?;if joined{connection.channel.end()?}done&=joined;}
        Ok(done)
    }
    pub fn close(&mut self)->io::Result<bool>{
        self.seal();let mut done=self.discovery.finished()?;
        for connection in self.connections.values_mut(){if connection.call.is_none(){connection.close()?}let joined=connection.closed&&connection.channel.finished()?;if joined{connection.channel.end()?}done&=joined;}
        Ok(done)
    }
    pub fn forget(&mut self,ended:&[api::SshProcess])->Vec<crate::chat::Event>{
        let failed=self.connections.values_mut().filter(|c|ended.contains(&c.process)).filter_map(|c|c.close().err().map(|error|crate::chat::Event::Failed{chat:c.chat,reason:error.to_string()})).collect();
        self.sessions.retain(|_,s|!ended.contains(&s.binding.process));failed
    }
    /// A failed chat's connections are dropped, not closed: each pending call is answered once with `reason`.
    pub fn abandon(&mut self,chat:u32,reason:&str)->Vec<crate::chat::Event>{
        self.sessions.remove(&chat);
        let ids=self.connections.iter().filter_map(|(&id,c)|(c.chat==chat).then_some(id)).collect::<Vec<_>>();
        ids.into_iter().filter_map(|id|self.connections.remove(&id)?.failed(reason)).collect()
    }
    pub fn step(&mut self,now:u64)->io::Result<Vec<crate::chat::Event>>{
        use crate::{channel::Event as Io,chat::Event};
        let mut events=Vec::new();let mut remove=Vec::new();let mut prompts=Vec::new();
        for (&id,connection) in &mut self.connections {
            let mut failure=None;
            let result=(||->io::Result<()>{
                if connection.closed{return if connection.call.is_some(){Err(io::Error::other("The Pi conversation ended before its request completed."))}else{Ok(())}}
                let required=crate::parts::permission::required(if matches!(connection.effect,Effect::Subscribe|Effect::State|Effect::Catalog(_)|Effect::Limits){"chat.open"}else{"chat.send"});
                let pi_cap=if matches!(connection.effect,Effect::Model){api::permission_capability_names::AGENT_PI_CONFIGURE}else{api::permission_capability_names::AGENT_PI};
                if !crate::parts::permission::permits(&self.policy,required)
                    ||!crate::parts::permission::permits(&self.policy,api::permission_capability_names::AGENT_PI)
                    ||!crate::parts::permission::permits(&self.policy,pi_cap){return Err(io::ErrorKind::PermissionDenied.into())}
                if connection.deadline.is_some_and(|at|now>=at){return Err(io::ErrorKind::TimedOut.into())}
                let Some(event)=connection.channel.step()?else{return Ok(())};
                match event {
                    Io::Connected=>{
                        if connection.channel.peer()?!=connection.process{return Err(io::ErrorKind::PermissionDenied.into())}
                        let observed=process::observed::Observed::new(self.tape.clone(),format!("chat/pi/{id}"));
                        if observed.sample(connection.process.pid)?.process!=connection.process{return Err(io::ErrorKind::NotFound.into())}
                        connection.verified=true;connection.channel.send(id,std::mem::take(&mut connection.request))?;
                    },
                    Io::Written{count,..}=>connection.written|=count>0,
                    Io::Stdout(bytes)=>{
                        let mut rows=Vec::new();connection.lines.feed(&bytes,|_,root|rows.push(root));
                        connection.lines.check()?;
                        for root in rows {
                            let chat=connection.chat;let session=self.sessions.get_mut(&chat).ok_or(io::ErrorKind::NotFound)?;
                            if root.get("event").is_some(){
                                if text(&root,"sessionId")!=session.registered()?.session{return Err(invalid())}
                                Self::first(&self.tape,session)?;Self::notice(&self.attachments,session,&root,&mut events)?;continue
                            }
                            if text(&root,"id")!=id.to_string()||text(&root,"sessionId")!=session.registered()?.session||root.get("ok")!=Some(&Json::Bool(true)){return Err(io::Error::other(root.get("error").and_then(Json::text).unwrap_or("Pi returned an invalid Chat response")))}
                            if matches!(connection.effect,Effect::Limits) {
                                if let Some(call)=connection.call.take(){events.push(Event::Reply{call,outcome:api::Outcome::Ok(super::limits::parsed(&root).encoded())});}
                                connection.close()?;continue
                            }
                            if let Some(state)=root.get("state"){
                                // Pi answers a prompt with state() taken just after sendUserMessage (pi.js request), before
                                // its turn starts: an acceptance receipt, older than the working state its subscription
                                // brings. As upstream (helper/harnesses/pi/src/bridge.rs:208-213 validates a
                                // response's state; only a subscription's is published, :387-395), it is checked, not shown.
                                if matches!(connection.effect,Effect::Prompt){Self::valid(session,state)?}
                                else{Self::first(&self.tape,session)?;Self::state(&self.attachments,session,state,&mut events)?;}
                            }
                            if let Effect::Send(text)=&connection.effect {
                                if root.get("state").is_none(){return Err(invalid())}
                                if !session.value.busy&&session.value.draft.as_deref()==Some("")&&session.value.dialog.is_none(){prompts.push((chat,connection.call.take(),text.clone()));}
                                else if let Some(call)=connection.call.take(){
                                    // Idle with text in its own prompt: the refusal names that text (0.1.9 terminal_draft).
                                    let draft=session.value.draft.as_deref().unwrap_or("");
                                    let outcome=if !session.value.busy&&session.value.dialog.is_none()&&!draft.is_empty(){api::Outcome::Error(super::backend::terminal_draft("Pi",draft))}
                                        else{api::Outcome::Error("not_ready: Pi is busy or has input in Terminal. Your Chat draft is preserved.".into())};
                                    events.push(Event::Reply{call,outcome});
                                }
                                connection.close()?;continue
                            }
                            if matches!(connection.effect,Effect::Catalog(_)){session.catalog=Some(Self::models(session,root.get("models").ok_or_else(invalid)?)?);}
                            if let Some(call)=connection.call.take(){events.push(Event::Reply{call,outcome:api::Outcome::Ok(if matches!(connection.effect,Effect::State){Vec::new()}else{api::ChatSent{written:true,uncertain:false,reason:None}.encoded()})});}
                            if matches!(connection.effect,Effect::Subscribe){connection.deadline=None}else{connection.close()?;}
                        }
                    },
                    Io::Eof{stderr:false}|Io::Exit{..}=>return Err(io::ErrorKind::UnexpectedEof.into()),_=>{},
                }Ok(())
            })();
            if let Err(error)=result{failure=Some(error.to_string());if let Err(error)=connection.close(){events.push(Event::Failed{chat:connection.chat,reason:error.to_string()});}}
            // The extension took nothing (pi.js checks before it hands the message over): a refusal of now, neither an unknown
            // delivery nor something the user must see to in Terminal.
            let busy=failure.as_deref().is_some_and(|reason|reason.starts_with("Pi is busy or has input in Terminal."));
            if busy&&let Some(call)=connection.call.take(){
                events.push(Event::Reply{call,outcome:api::Outcome::Error(format!("not_ready: {}",failure.as_deref().unwrap_or_default()))});
            }else if let Some(reason)=failure {
                events.extend(connection.failed(&reason));
                if !matches!(connection.effect,Effect::Subscribe|Effect::Limits)&&let Some(session)=self.sessions.get_mut(&connection.chat){session.value.attention=Some(reason.clone());events.push(Event::Value{chat:session.binding.chat,value:session.value.clone()});if matches!(connection.effect,Effect::Catalog(_)){session.catalog=Some(api::ChatCatalog{error:Some(reason),..Default::default()});}}
            }
            if connection.closed {match connection.channel.finished().and_then(|joined|{if joined{connection.channel.end()?;}Ok(joined)}) {
                Ok(joined)=>if joined{remove.push(id)},Err(error)=>events.push(Event::Failed{chat:connection.chat,reason:error.to_string()}),
            }}
        }
        for id in remove{self.connections.remove(&id);}
        for (chat,call,text) in prompts {
            if let Err(error)=self.request(chat,call,Effect::Prompt,"prompt",vec![("text",Json::Text(text))],now)&&let Some(call)=call{events.push(Event::Reply{call,outcome:api::Outcome::Ok(api::ChatSent{written:false,uncertain:false,reason:Some(error.to_string())}.encoded())});}
        }
        Ok(events)
    }
    fn models(session:&Session,root:&Json)->io::Result<api::ChatCatalog>{
        let models=root.list().ok_or_else(invalid)?.iter().map(|model|{
            let id=format!("{}/{}",text(model,"provider"),text(model,"id"));
            let efforts=model.get("thinkingLevels").and_then(Json::list).ok_or_else(invalid)?.iter().map(|effort|{let effort=effort.text().ok_or_else(invalid)?;Ok(api::ChatChoice{id:effort.into(),label:effort.into(),detail:None})}).collect::<io::Result<Vec<_>>>()?;
            Ok(api::ChatModel{choice:api::ChatChoice{id,label:text(model,"name"),detail:Some(text(model,"provider"))},default:None,efforts})
        }).collect::<io::Result<_>>()?;
        Ok(api::ChatCatalog{models,current:session.value.model.clone(),..Default::default()})
    }
    fn valid(session:&Session,state:&Json)->io::Result<()> {
        if text(state,"sessionId")!=session.registered()?.session||!state.get("leafId").is_some_and(|leaf|matches!(leaf,Json::Null|Json::Text(_)))
            ||state.get("busy").and_then(boolean).is_none()||state.get("editor").and_then(Json::text).is_none(){return Err(invalid())}
        Ok(())
    }
    /// An unnamed session's first prompt, read once from the start of its transcript (`HEAD` bytes); a session with no
    /// prompt yet is read again next time.
    fn first(tape:&crate::tape::Tape,session:&mut Session)->io::Result<()> {
        use std::io::Read;use std::os::unix::ffi::OsStrExt;
        if session.first.is_some(){return Ok(())}
        let Some(path)=session.registration.as_ref().and_then(|registration|registration.transcript.clone()) else {return Ok(())};
        let bytes=tape.call("chat/pi/first","read",crate::value::bytes(path.as_os_str().as_bytes()).encoded(),||{
            let mut bytes=Vec::new();
            match std::fs::File::open(&path) {Ok(file)=>{file.take(HEAD).read_to_end(&mut bytes)?;},Err(error) if error.kind()==io::ErrorKind::NotFound=>{},Err(error)=>return Err(error)}
            Ok(bytes)
        });
        // 0.1.9 history.rs titled: a missing/unreadable head leaves only the title unknown, not the state.
        if let Ok(bytes)=bytes {session.first=first_prompt(&bytes);}
        Ok(())
    }
    fn state(attachments:&Path,session:&mut Session,state:&Json,events:&mut Vec<crate::chat::Event>)->io::Result<()> {
        Self::valid(session,state)?;
        let value=&mut session.value;
        value.busy=boolean(state.get("busy").ok_or_else(invalid)?).ok_or_else(invalid)?;
        if !value.busy{session.turns.last.open=false;}
        value.pending=state.get("pending").and_then(boolean).unwrap_or(false);value.draft=Some(state.get("editor").and_then(Json::text).ok_or_else(invalid)?.into());
        // Pi's name (`/name`), else the session's first prompt, the label Pi's own session list shows (0.1.9 a20847a97).
        value.title=state.get("name").and_then(Json::text).map(str::to_owned).or_else(||session.first.clone());value.leaf=state.get("leafId").and_then(Json::text).map(str::to_owned);
        value.model=state.get("model").filter(|m|matches!(m,Json::Object(_))).map(|m|format!("{}/{}",text(m,"provider"),text(m,"id")));value.model_label=state.get("model").and_then(|m|m.get("name")).and_then(Json::text).map(str::to_owned);
        value.effort=state.get("effort").and_then(Json::text).map(str::to_owned);
        value.usage=usage(state.get("usage"),state.get("totals"));
        value.interactions=state.get("uiPrompts").and_then(Json::list).map_or(Vec::new(),|ps|ps.iter().filter_map(|prompt|Self::interaction(&session.turns,prompt)).collect());
        value.dialog=state.get("uiPrompt").and_then(|p|p.get("kind")).and_then(Json::text).map(str::to_owned);value.busy|=value.dialog.is_some();
        value.activity=Some(if value.dialog.is_some(){"waiting"}else if value.busy{"working"}else{"idle"}.into());value.attention=value.dialog.as_ref().map(|_|"Pi needs an answer in Terminal. Your Chat draft is preserved.".into());
        value.commands=state.get("commands").and_then(Json::list).map_or(Vec::new(),|cs|cs.iter().filter_map(|c|c.get("name").and_then(Json::text).map(|name|format!("/{name}"))).collect());
        events.push(crate::chat::Event::Value{chat:session.binding.chat,value:value.clone()});
        if let Some(partial)=state.get("partial").filter(|p|matches!(p,Json::Object(_))){Self::snapshot(attachments,session,partial,false,events)?;}
        Ok(())
    }
    fn interaction(turns:&Turns,prompt:&Json)->Option<api::ChatInteraction>{
        let kind=prompt.get("kind")?.text()?;if !["select","confirm","input"].contains(&kind){return None}
        let id=prompt.get("id")?.text()?.to_owned();let options=if kind=="confirm"{vec!["Yes","No"]}else{prompt.get("options").and_then(Json::list).into_iter().flatten().filter_map(Json::text).collect()};
        Some(api::ChatInteraction{id:id.clone(),key:None,approval:kind=="confirm",blocking:true,turn:prompt.get("turnId").and_then(Json::text).map(|turn|turns.name(turn)),record:prompt.get("toolCallId").and_then(Json::text).map(|id|format!("tool-{id}")),questions:vec![api::ChatQuestion{id,header:text(prompt,"title"),text:text(prompt,"message"),secret:false,multiple:false,custom:kind=="input",content:Vec::new(),options:options.into_iter().enumerate().map(|(i,label)|api::ChatChoice{id:i.to_string(),label:label.into(),detail:None}).collect()}]})
    }
    fn snapshot(attachments:&Path,session:&mut Session,value:&Json,complete:bool,events:&mut Vec<crate::chat::Event>)->io::Result<()> {
        let row=Json::Object(vec![("type".into(),Json::Text("message".into())),("id".into(),Json::Text(text(value,"id"))),("message".into(),value.get("message").cloned().ok_or_else(invalid)?)]);
        let mut turn=Turn{id:session.turns.name(&text(value,"turnId")),open:true};let items=project(attachments,&row,&mut turn,complete,&mut |_|{});
        for item in &items{session.records.insert(item.record.id.clone(),item.clone());}
        events.push(crate::chat::Event::Records{chat:session.binding.chat,items,historical:false,earlier:false,reset:false});Ok(())
    }
    fn notice(attachments:&Path,session:&mut Session,root:&Json,events:&mut Vec<crate::chat::Event>)->io::Result<()> {
        let value=root.get("value").unwrap_or(root);
        match text(root,"event").as_str(){
            "state"=>Self::state(attachments,session,value,events)?,
            "message_start"|"message_end"=>if let Some(entry)=value.get("entry"){let items=project(attachments,entry,session.turns.of(&text(value,"turnId"),entry),true,&mut |_|{});for item in &items{session.records.insert(item.record.id.clone(),item.clone());}events.push(crate::chat::Event::Records{chat:session.binding.chat,items,historical:false,earlier:false,reset:false});},
            "message_update"=>if let Some(block)=value.get("block") {
                let message=Json::Object(vec![("role".into(),Json::Text("assistant".into())),("timestamp".into(),value.get("timestamp").cloned().unwrap_or(Json::Null)),("content".into(),Json::List(vec![block.clone()]))]);
                let partial=Json::Object(vec![("id".into(),Json::Text(text(value,"id"))),("turnId".into(),Json::Text(text(value,"turnId"))),("message".into(),message)]);Self::snapshot(attachments,session,&partial,false,events)?;
            }else if let Some(change)=value.get("change") {
                let (kind,key)=match text(change,"type").as_str(){"text_delta"=>(3,""),"thinking_delta"=>(4,"Thinking"),_=>return Ok(())};
                let index=change.get("contentIndex").and_then(Json::number).ok_or_else(invalid)?;let id=format!("{}-{index}",text(value,"id"));
                let item=session.records.entry(id.clone()).or_insert_with(||chat::Item{record:api::ChatRecord{id,turn:Some(session.turns.name(&text(value,"turnId"))),kind:api::ChatKind(kind),inline_reasoning:kind==4,title:key.into(),time_ms:value.get("timestamp").and_then(Json::number).and_then(super::date::bounded),..Default::default()},..Default::default()});item.record.text.push_str(&text(change,"delta"));
                events.push(crate::chat::Event::Records{chat:session.binding.chat,items:vec![item.clone()],historical:false,earlier:false,reset:false});
            },
            "tool_execution_update"=>if let Some(result)=value.get("partialResult")&&let Some(item)=session.records.get_mut(&format!("tool-{}",text(value,"toolCallId"))){item.output=content(result.get("content"));events.push(crate::chat::Event::Records{chat:session.binding.chat,items:vec![item.clone()],historical:false,earlier:false,reset:false});},
            _=>{},
        }Ok(())
    }
}

/// Only Dispatch-owned installation bytes may be removed; user edits always survive.
pub(crate) fn installed(script: &[u8], receipt: Option<&[u8]>) -> bool {
    if !script.starts_with(MARKER) { return false }
    let digest: String = messages::sha256::hash(script).iter().map(|byte| format!("{byte:02x}")).collect();
    match receipt {
        None => script == SCRIPT || OLD.contains(&digest.as_str()),
        Some(receipt) => std::str::from_utf8(receipt).ok().and_then(|text| Json::parse(text).ok())
            .is_some_and(|value| value.get("owner").and_then(Json::text) == Some(OWNER) &&
                value.get("sha256").and_then(Json::text) == Some(digest.as_str())),
    }
}

/// The turn a branch's entries belong to, named by the message that started it. A message sent while Pi works joins the
/// running turn: only one after a turn's last reply starts another (`pi.js` `turnOf` reads the same).
#[derive(Clone)]
pub struct Turn { pub id: String, pub open: bool }

impl Default for Turn { fn default() -> Self { Self { id: "history".into(), open: false } } }

/// Whether an assistant message is its turn's last: any other goes on with a tool call.
pub(super) fn ends(message: &Json) -> bool {
    matches!(message.get("stopReason").and_then(Json::text), Some("stop" | "length" | "error" | "aborted"))
}

/// A live session's turns. An earlier bridge, which a running Pi keeps until `/reload`, names the turn by its newest
/// message, also one that joined it: `joined` holds the turn those really are in, as the transcript has it.
#[derive(Default)]
struct Turns { last: Turn, joined: BTreeMap<String, String> }

impl Turns {
    fn name(&self, turn: &str) -> String { self.joined.get(turn).map_or(turn, String::as_str).into() }
    /// The turn the bridge's `turn` is, as it was before `entry`.
    fn of(&mut self, turn: &str, entry: &Json) -> &mut Turn {
        let user = entry.get("message").is_some_and(|message| text(message, "role") == "user");
        let starts = user && turn == text(entry, "id");
        if starts && self.last.open { self.joined.insert(turn.into(), self.last.id.clone()); }
        let id = self.name(turn);
        if !starts || self.last.open {
            if self.last.id != id { self.last = Turn { open: id != "history", id }; }
            self.last.open |= user;
        }
        &mut self.last
    }
}

pub struct Reader {
    session: String,
    attachments: PathBuf,
    turn: Turn,
    lines: super::json::Lines,
    header: bool,
    pub compatible: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl Reader {
    pub fn new(session: &str, attachments: &Path) -> Self {
        Self { session: session.into(), attachments: attachments.into(), turn: Turn::default(), lines: super::json::Lines::new(LIMIT),
            header: false, compatible: false, model: None, effort: Some("off".into()) }
    }

    pub fn begin(&mut self, turn: Turn) { self.turn = turn; }
    pub fn session_id(&self) -> Option<&str> { self.compatible.then_some(self.session.as_str()) }
    pub fn context(&self)->Option<String> {(self.turn.id!="history").then(||self.turn.id.clone())}

    pub fn feed(&mut self, bytes: &[u8], present: &mut impl FnMut(&mut chat::Item)) -> Vec<(u64, chat::Item)> {
        let mut lines = std::mem::replace(&mut self.lines, super::json::Lines::new(LIMIT));
        let mut records = Vec::new();
        lines.feed(bytes, |offset, value| {
            records.extend(self.parse(&value, present).into_iter().map(|record| (offset, record)));
        });
        self.lines = lines;
        records
    }

    pub fn parse(&mut self, root: &Json, present: &mut impl FnMut(&mut chat::Item)) -> Vec<chat::Item> {
        let kind = text(root, "type");
        if kind == "session" {
            self.compatible = !self.header && text(root, "id") == self.session &&
                matches!(root.get("version").and_then(Json::number), Some(2 | 3));
            self.header = true;
            return Vec::new();
        }
        if self.session_id().is_none() || entry(root).is_none() { return Vec::new() }
        if kind == "thinking_level_change" {
            self.effort = root.get("thinkingLevel").and_then(Json::text).map(str::to_owned);
        }
        let configuration = if kind == "model_change" {
            Some((text(root, "provider"), text(root, "modelId")))
        } else {
            root.get("message").filter(|value| text(value, "role") == "assistant")
                .map(|value| (text(value, "provider"), text(value, "model")))
        };
        if let Some((provider, model)) = configuration && !model.is_empty() {
            self.model = Some(if provider.is_empty() { model } else { format!("{provider}/{model}") });
        }
        project(&self.attachments, root, &mut self.turn, true, present)
    }
}

pub fn entry(value: &Json) -> Option<(&str, Option<&str>)> {
    if value.get("type").and_then(Json::text) == Some("session") { return None }
    let id = value.get("id")?.text().filter(|id| !id.is_empty())?;
    match value.get("parentId")? {
        Json::Null => Some((id, None)),
        value => Some((id, Some(value.text().filter(|parent| !parent.is_empty() && *parent != id)?))),
    }
}

fn text(value: &Json, key: &str) -> String { value.get(key).and_then(Json::text).unwrap_or_default().into() }
fn boolean(value: &Json) -> Option<bool> { if let Json::Bool(value) = value { Some(*value) } else { None } }
/// 0.1.9 Pi harness.rs:951-1001: unknown counters stay absent; zero is known, and counts round as Pi reports them.
fn usage(context:Option<&Json>,totals:Option<&Json>)->Option<api::ChatUsage> {
    let mut usage=api::ChatUsage::default();
    if let Some(context)=context.filter(|value|matches!(value,Json::Object(_))) {
        usage.last=context.get("tokens").and_then(Json::number).and_then(|n|n.try_into().ok());
        usage.window=context.get("contextWindow").and_then(Json::number).and_then(|n|n.try_into().ok());
    }
    if let Some(totals)=totals.filter(|value|matches!(value,Json::Object(_))) {
        let real=|field:&str|match totals.get(field) {Some(Json::Number(n))=>Some(*n as f64),Some(Json::Decimal(text))=>text.parse::<f64>().ok(),_=>None}.filter(|n|n.is_finite()&&*n>=0.0);
        usage.input=real("input").map(|n|n.round() as i64 as u64);
        usage.output=real("output").map(|n|n.round() as i64 as u64);
        usage.cost_usd=real("cost");
        usage.subscription=(totals.get("subscription").and_then(boolean)==Some(true)).then_some(true);
    }
    (usage!=api::ChatUsage::default()).then_some(usage)
}

fn printable(value: &Json) -> String { value.text().map(str::to_owned).unwrap_or_else(|| value.write()) }

/// The longest title the helper sends, in characters; a longer one ends in "…" at a word (0.1.9 a20847a97).
const TITLE: usize = 100;
/// The bytes of a transcript's start that may hold its first prompt.
const HEAD: u64 = 65536;

/// Text as a one-line title: control characters and runs of white space become one space, at most `TITLE` characters.
pub(super) fn title(text: &str) -> Option<String> {
    let line = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    if line.is_empty() { return None }
    if line.chars().count() <= TITLE { return Some(line) }
    let cut: String = line.chars().take(TITLE).collect();
    let head = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    Some(format!("{}…", head.trim_end()))
}

/// The session's first user message, the label Pi's own session list shows for an unnamed session.
pub(super) fn first_prompt(bytes: &[u8]) -> Option<String> {
    bytes.split(|byte| *byte == b'\n').find_map(|line| {
        let document = Json::parse(std::str::from_utf8(line).ok()?).ok()?;
        let message = document.get("message").filter(|_| text(&document, "type") == "message")?;
        if text(message, "role") != "user" { return None }
        title(&content(message.get("content")))
    })
}

fn content(value: Option<&Json>) -> String {
    let Some(value) = value else { return String::new() };
    if let Some(text) = value.text() { return text.into() }
    value.list().into_iter().flatten().filter_map(|block| match text(block, "type").as_str() {
        "text" => block.get("text").and_then(Json::text).map(str::to_owned),
        "image" => Some("[Image]".into()),
        _ => None,
    }).collect::<Vec<_>>().join("\n")
}

/// Pi native fields use the same literal shell and patch display policy as other harnesses.
fn presentation(row:&mut chat::Item) {
    if row.record.kind!=ChatKind::TOOL||row.record.text.is_empty() {return}
    let parsed=Json::parse(&row.record.text).ok();
    let field=|key|parsed.as_ref().and_then(|value|super::tool::text(value,key));
    let directory=field("workdir").or_else(||field("cwd")).map(std::path::Path::new);
    let command=field("cmd").or_else(||field("command"));
    let input=field("patch").or_else(||field("input")).or(command).unwrap_or(&row.record.text);
    let name=row.record.title.rsplit('.').next().unwrap_or("").to_lowercase();
    let shell=matches!(name.as_str(),"shell"|"bash"|"exec_command"|"shell_command");
    let mut display=if shell&&(command.is_some()||parsed.is_none()) {
        super::tool::shell(command.unwrap_or(&row.record.text),directory.unwrap_or(std::path::Path::new("")))
    }else{api::ChatTool::default()};
    let mut documents=if display.read.is_some() {Vec::new()}else{super::tool::patch(input,field("workdir").map(std::path::Path::new))};
    if documents.is_empty()&&(row.output.contains("+++ ")||row.output.contains("*** Update File: ")) {
        documents=super::tool::patch(&row.output,field("workdir").map(std::path::Path::new));
    }
    if documents.is_empty()&&let Some(path)=field("file_path").or_else(||field("path")).or_else(||field("file_name")) {
        documents.push((api::ChatDocument{path:path.as_bytes().to_vec(),workdir:field("workdir").map(|path|path.as_bytes().to_vec()),..Default::default()},String::new()));
    }
    let patch=matches!(row.record.title.as_str(),"Edit"|"MultiEdit"|"Write")||matches!(name.as_str(),"apply_patch"|"patch");
    if display.title.is_empty()&&!documents.is_empty() {
        let diff=documents.iter().any(|(_,diff)|!diff.is_empty());
        display.kind=if patch {"patch"}else if diff {"diff"}else{"read"}.into();
        display.title=if patch {"Patch"}else if diff {"Review changes"}else{"Read"}.into();
        display.symbol=if patch {"pencil.line"}else if diff {"doc.text.magnifyingglass"}else{"doc.text"}.into();
        display.summary=documents.iter().map(|(document,_)|String::from_utf8_lossy(&document.path)).collect::<Vec<_>>().join(", ");
        display.input=command.unwrap_or("").into();display.language="shell".into();
    }else if display.title.is_empty() {
        display.kind="tool".into();display.title=if row.record.title.is_empty(){"Tool"}else{&row.record.title}.into();
        display.symbol="wrench.and.screwdriver".into();
        display.input=parsed.as_ref().map(|value|value.write_pretty(true)).unwrap_or_else(||row.record.text.clone());
        display.language=if parsed.is_some(){"json"}else{"text"}.into();
        display.summary=field("description").or_else(||field("query")).unwrap_or("").into();
    }
    display.directory=directory.map(|path|path.as_os_str().as_encoded_bytes().to_vec());
    display.patch=patch;display.failed=row.record.exit_code.is_some_and(|code|code!=0);
    for (_,diff) in &documents {
        display.additions+=diff.split('\n').filter(|line|line.starts_with('+')).count() as u64;
        display.deletions+=diff.split('\n').filter(|line|line.starts_with('-')).count() as u64;
    }
    row.record.tool=Some(display);
    (row.record.documents,row.diffs)=documents.into_iter().unzip();
}

pub fn project(attachments: &Path, root: &Json, turn: &mut Turn, complete: bool, present: &mut impl FnMut(&mut chat::Item)) -> Vec<chat::Item> {
    let id = text(root, "id");
    let kind = text(root, "type");
    let message = root.get("message");
    let time = root
        .get("timestamp")
        .and_then(Json::text)
        .and_then(super::date::parse)
        .or_else(|| {
            message
                .and_then(|v| v.get("timestamp"))
                .and_then(Json::number)
                .and_then(super::date::bounded)
        })
        .or(Some(0));
    let mut records = Vec::new();
    let mut add =
        |id: String, kind, value: String, title: String, output: String, completed, exit_code| {
            records.push(chat::Item {
                // Pi's thinking shows inline and folds into a finished turn's steps, as Claude's (0.1.9 d85b53620).
                record: ChatRecord { id, turn: Some(turn.id.clone()), kind, text: value, title, inline_reasoning: kind == ChatKind(4),
                    completed, exit_code, time_ms: time, ..ChatRecord::default() },
                output, ..chat::Item::default()
            });
        };
    if kind == "branch_summary" && !text(root, "summary").is_empty() {
        add(
            format!("pi-{id}"),
            ChatKind(6),
            text(root, "summary"),
            "Branch summary".into(),
            String::new(),
            false,
            None,
        );
    } else if kind == "custom_message" && root.get("display").and_then(boolean) == Some(true)
    {
        add(
            format!("pi-{id}"),
            ChatKind(6),
            content(root.get("content")),
            root.get("customType")
                .and_then(Json::text)
                .unwrap_or("Pi extension")
                .into(),
            String::new(),
            false,
            None,
        );
    }
    if kind != "message" {
        return records;
    }
    let Some(message) = message else {
        return records;
    };
    let role = text(message, "role");
    if role == "user" {
        let joins = std::mem::replace(&mut turn.open, true);
        if !joins { turn.id = id.clone(); }
        let mut start = chat::Item { record: ChatRecord {
            id: format!("{id}:started"), turn: Some(turn.id.clone()), kind: ChatKind(0),
            time_ms: time, ..ChatRecord::default()
        }, ..chat::Item::default() };
        if !joins { records.push(start.clone()); }
        let value = content(message.get("content"));
        if !value.is_empty() {
            start.record.id = format!("user-{id}");
            start.record.kind = ChatKind(2);
            (start.record.text, start.record.content) = super::attachments::project(attachments, message.get("content"), &value);
            records.push(start);
        }
        return records;
    }
    match role.as_str() {
        "assistant" => {
            let assistant = message
                .get("timestamp")
                .and_then(Json::number)
                .map(|time| format!("pi-live-{time}"))
                .unwrap_or_else(|| format!("pi-{id}"));
            for (index, block) in message
                .get("content")
                .and_then(Json::list)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let kind = text(block, "type");
                let value = text(
                    block,
                    if kind == "thinking" {
                        "thinking"
                    } else {
                        "text"
                    },
                );
                match kind.as_str() {
                    "text" if !value.is_empty() => add(
                        format!("{assistant}-{index}"),
                        ChatKind(3),
                        value,
                        String::new(),
                        String::new(),
                        complete,
                        None,
                    ),
                    "thinking"
                        if !value.is_empty()
                            && block.get("redacted").and_then(boolean) != Some(true) =>
                    {
                        add(
                            format!("{assistant}-{index}"),
                            ChatKind(4),
                            value,
                            "Thinking".into(),
                            String::new(),
                            complete,
                            None,
                        )
                    }
                    "toolCall" => {
                        let arguments = block.get("arguments").map(printable).unwrap_or_default();
                        add(
                            format!("tool-{}", text(block, "id")),
                            ChatKind(5),
                            arguments,
                            text(block, "name"),
                            String::new(),
                            false,
                            None,
                        );
                    }
                    _ => {}
                }
            }
            let stop = text(message, "stopReason");
            if ["error", "aborted"].contains(&stop.as_str()) {
                let aborted = stop == "aborted";
                add(
                    format!("pi-{id}-error"),
                    ChatKind(6),
                    message
                        .get("errorMessage")
                        .and_then(Json::text)
                        .unwrap_or(if aborted {
                            "Response interrupted."
                        } else {
                            "Pi could not complete this response."
                        })
                        .into(),
                    if aborted { "Interrupted" } else { super::ERROR }.into(),
                    String::new(),
                    false,
                    None,
                );
            }
            if ends(message) {
                add(
                    format!("{}:ended", turn.id),
                    ChatKind(1),
                    String::new(),
                    String::new(),
                    String::new(),
                    false,
                    None,
                );
            }
            turn.open = !ends(message) && turn.id != "history";
        }
        "toolResult" | "bashExecution" => {
            let bash = role == "bashExecution";
            let code = if bash {
                message.get("exitCode")
            } else {
                message.get("details").and_then(|v| v.get("exitCode"))
            }
            .and_then(Json::number)
            .and_then(|v| v.try_into().ok())
            .or_else(|| {
                (message
                    .get(if bash { "cancelled" } else { "isError" })
                    .and_then(boolean)
                    == Some(true))
                .then_some(1)
            });
            add(
                if bash {
                    format!("pi-bash-{id}")
                } else {
                    format!("tool-{}", text(message, "toolCallId"))
                },
                ChatKind(5),
                if bash {
                    text(message, "command")
                } else {
                    String::new()
                },
                if bash {
                    "bash".into()
                } else {
                    text(message, "toolName")
                },
                if bash {
                    text(message, "output")
                } else {
                    content(message.get("content"))
                },
                true,
                code,
            );
        }
        "custom" | "hookMessage"
            if message.get("display").and_then(boolean) == Some(true) =>
        {
            add(
                format!("pi-{id}"),
                ChatKind(6),
                content(message.get("content")),
                message
                    .get("customType")
                    .and_then(Json::text)
                    .unwrap_or("Pi extension")
                    .into(),
                String::new(),
                false,
                None,
            )
        }
        _ => {}
    }
    for row in &mut records {
        presentation(row);
        present(row);
    }
    records
}

pub(super) mod screen {
// Pi command screen rules, from the native Pi harness.

fn parts(screen: &str) -> Option<(Vec<&str>, Vec<&str>)> {
    if screen.len() > 65_536 {
        return None;
    }
    let lines: Vec<_> = screen.split('\n').map(str::trim).collect();
    let rules: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| rule(line))
        .map(|(index, _)| index)
        .collect();
    let [.., top, bottom] = rules.as_slice() else {
        return None;
    };
    Some((
        lines[..*top]
            .iter()
            .copied()
            .filter(|line| !line.is_empty() && !rule(line))
            .collect(),
        lines[top + 1..*bottom]
            .iter()
            .copied()
            .filter(|line| !line.is_empty())
            .collect(),
    ))
}

fn rule(line: &str) -> bool {
    !line.is_empty() && line.chars().all(|character| character == '─')
}

pub fn state(screen: &str) -> Option<&'static str> {
    let (above, editor) = parts(screen)?;
    if above
        .iter()
        .rev()
        .take(2)
        .any(|line| line.contains("to interrupt") || line.contains("to cancel)")
            || line.chars().next().is_some_and(|character| ('\u{2800}'..='\u{28ff}').contains(&character))
                && line.contains("Working"))
    {
        return Some("working");
    }
    if editor.is_empty() {
        return Some("idle");
    }
    let selector = editor.iter().any(|line| {
        let lower = line.to_lowercase();
        let counter = line
            .strip_prefix('(')
            .and_then(|line| line.strip_suffix(')'))
            .and_then(|line| line.split_once('/'))
            .is_some_and(|(left, right)| {
                [left, right].iter().all(|digits| {
                    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
                })
            });
        line.starts_with('→')
            || line.starts_with('›')
            || lower.contains("cancel")
            || lower.contains("navigate")
            || lower.contains("enter to select")
            || lower.contains("enter toggle")
            || counter
    });
    Some(if selector { "selector" } else { "working" })
}

pub fn output(before: &str, screen: &str) -> Option<String> {
    if state(screen) != Some("idle") {
        return None;
    }
    let (previous, _) = parts(before)?;
    let anchor = previous.last()?;
    let (above, _) = parts(screen)?;
    let index = above.iter().rposition(|line| line == anchor)?;
    let added = &above[index + 1..];
    (!added.is_empty()).then(|| added.join("\n"))
}

#[derive(Default)]
pub struct Command {
    before: Option<String>,
}
impl Command {
    pub fn step(
        &mut self,
        text: &str,
        screen: &super::super::backend::Screen,
        settled: bool,
    ) -> super::super::codex::native::menu::Step {
        use super::super::codex::native::menu::{Menu, Step, Input};
        if let Some(before) = &self.before {
            if state(&screen.text) == Some("selector") {
                return Step::Fail(std::io::Error::other("attention: Pi needs an answer in Terminal. Your Chat draft is preserved."));
            }
            if let Some(output) = output(before, &screen.text) {
                return Step::Done(Menu {
                    result: Some((
                        text.trim().into(),
                        output,
                    )),
                    ..Menu::default()
                });
            }
            if settled && state(&screen.text) == Some("idle") && screen.text != *before {
                return Step::Done(Menu::default());
            }
            return Step::Wait;
        }
        if state(&screen.text) != Some("idle") {
            return Step::Wait;
        }
        self.before = Some(screen.text.clone());
        Step::Keys(vec![Input::Paste(text.into()), Input::Key(term::Key::Enter)])
    }
}

}

/// A transcript's first lines as Pi 1.5 writes them: the header, its settings, then the conversation.
#[cfg(test)]
fn transcript_head(lines: &[&str]) -> Vec<u8> {
    let mut bytes = br#"{"type":"session","version":3,"id":"s1","timestamp":"2026-11-10T10:00:00.000Z","cwd":"/home/sam/app"}"#.to_vec();
    for line in lines {
        bytes.push(b'\n');
        bytes.extend_from_slice(line.as_bytes());
    }
    bytes
}

/// An unnamed session is titled by its first user message as one line, as Pi's own session list labels it: settings
/// and the agent's messages before it are skipped, text blocks join, white space and control characters fold (0.1.9
/// a20847a97 history.test.rs).
#[cfg(test)]
#[test]
fn first_prompt_titles_an_unnamed_session() {
    const MODEL: &str = r#"{"type":"model_change","id":"a1","parentId":null,"timestamp":"2026-11-10T10:00:00.001Z","provider":"anthropic","modelId":"model"}"#;
    let bytes = transcript_head(&[
        MODEL,
        r#"{"type":"message","id":"m1","parentId":"a1","timestamp":"2026-11-10T10:00:01.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Ready."}]}}"#,
        r#"{"type":"message","id":"m2","parentId":"m1","timestamp":"2026-11-10T10:00:02.000Z","message":{"role":"user","content":[{"type":"text","text":"Fix the\n\tlogin  bug"},{"type":"text","text":"in auth.rs"}]}}"#,
        r#"{"type":"message","id":"m3","parentId":"m2","timestamp":"2026-11-10T10:00:03.000Z","message":{"role":"user","content":"Later prompt"}}"#,
    ]);
    assert_eq!(first_prompt(&bytes).as_deref(), Some("Fix the login bug in auth.rs"));
    // A head cut inside a line still finds a prompt in a complete one; none yet is no title.
    assert_eq!(first_prompt(&transcript_head(&[MODEL])), None);
    let cut = transcript_head(&[r#"{"type":"message","id":"m2","parentId":null,"message":{"role":"user","content":"Fix"#]);
    assert_eq!(first_prompt(&cut), None);
}

/// A title is one line of at most `TITLE` characters, a longer one cut at a word with "…".
#[cfg(test)]
#[test]
fn titles_are_one_bounded_line() {
    assert_eq!(title("  \n "), None);
    assert_eq!(title("Rename\u{7}the tab").as_deref(), Some("Rename the tab"));
    let long = "word ".repeat(40);
    let cut = title(&long).unwrap();
    assert!(cut.ends_with("word…"), "{cut}");
    assert!(cut.chars().count() <= TITLE + 1, "{cut}");
    let unbroken = "x".repeat(150);
    assert_eq!(title(&unbroken).unwrap().chars().count(), TITLE + 1);
}

/// Pi's thinking is shown inline in the thread and folded into a finished turn's steps, as Claude's: its records say so
/// (`inline_reasoning`), from a transcript entry and from a streamed thinking delta alike (0.1.9 d85b53620).
#[cfg(test)]
#[test]
fn pis_thinking_is_inline_reasoning() {
    let entry = Json::parse(r#"{"type":"message","id":"m1","timestamp":"2026-11-10T10:00:01.000Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"Weighing it"},{"type":"text","text":"Done."}]}}"#).unwrap();
    let items = project(Path::new("/nonexistent"), &entry, &mut Turn::default(), true, &mut |_| {});
    let thinking = items.iter().find(|item| item.record.kind == ChatKind(4)).expect("the thinking record");
    assert!(thinking.record.inline_reasoning);
    assert!(items.iter().filter(|item| item.record.kind != ChatKind(4)).all(|item| !item.record.inline_reasoning));
}

#[cfg(test)]
pub(super) mod steered {
    use super::*;

    pub fn row(id: usize, message: &str) -> String {
        let parent = if id == 0 { "null".into() } else { format!("\"m{}\"", id - 1) };
        format!(r#"{{"type":"message","id":"m{id}","parentId":{parent},"timestamp":"2026-11-10T10:00:01.000Z","message":{message}}}"#)
    }
    /// A message sent while a tool ran (m3), two sent together (m6, m7), and one after the turn's last reply (m9).
    pub fn conversation() -> Vec<String> {
        let user = |text: &str| format!(r#"{{"role":"user","content":"{text}"}}"#);
        let assistant = |stop: &str, at: usize| format!(r#"{{"role":"assistant","timestamp":{at},"stopReason":"{stop}","content":[{{"type":"thinking","thinking":"Weighing it"}},{{"type":"text","text":"Reply"}}]}}"#);
        let result = r#"{"role":"toolResult","toolCallId":"t","toolName":"bash","content":"ok"}"#.to_owned();
        [user("Start"), assistant("toolUse", 1), result.clone(), user("Also this"), assistant("toolUse", 4), result, user("And"), user("That"),
            assistant("stop", 8), user("Next"), assistant("aborted", 10), user("Last"), assistant("stop", 12)]
            .iter().enumerate().map(|(id, message)| row(id, message)).collect()
    }
    pub const TURNS: [&str; 13] = ["m0", "m0", "m0", "m0", "m0", "m0", "m0", "m0", "m0", "m9", "m9", "m11", "m11"];

    fn markers(items: &[chat::Item], kind: i32) -> Vec<&str> {
        items.iter().filter(|item| i32::try_from(item.record.kind.0) == Ok(kind)).filter_map(|item| item.record.turn.as_deref()).collect()
    }
    fn check(entries: Vec<Vec<chat::Item>>) {
        for (at, items) in entries.iter().enumerate() {
            assert!(!items.is_empty());
            assert!(items.iter().all(|item| item.record.turn.as_deref() == Some(TURNS[at])), "m{at}: {items:?}");
        }
        let items = entries.concat();
        assert_eq!(markers(&items, 0), ["m0", "m9", "m11"], "one start a turn");
        assert_eq!(markers(&items, 1), ["m0", "m9", "m11"], "one end a turn");
        assert_eq!(markers(&items, 2).len(), 6, "every message shows");
    }

    /// A message sent while Pi works joins the running turn, so the turn ends, and folds its thinking, once.
    #[test]
    fn a_message_sent_mid_turn_joins_the_running_turn() {
        let mut turn = Turn::default();
        check(conversation().iter().map(|row| project(Path::new("/nonexistent"), &Json::parse(row).unwrap(), &mut turn, true, &mut |_| {})).collect());
    }

    /// Live events agree with the transcript, from this bridge and from an earlier one, which names a turn by its newest
    /// message; also for a helper that connects while the turn runs, when this bridge names it.
    #[test]
    fn live_events_name_the_transcripts_turns() {
        let live = |turns: &mut Turns, row: &str, named: &str| {
            let entry = Json::parse(row).unwrap();
            project(Path::new("/nonexistent"), &entry, turns.of(named, &entry), true, &mut |_| {})
        };
        let rows = conversation();
        let mut turns = Turns::default();
        check(rows.iter().zip(TURNS).map(|(row, turn)| live(&mut turns, row, turn)).collect());
        let (mut turns, mut newest) = (Turns::default(), String::new());
        check(rows.iter().enumerate().map(|(at, row)| {
            if row.contains(r#""role":"user""#) { newest = format!("m{at}"); }
            live(&mut turns, row, &newest)
        }).collect());
        assert_eq!(turns.name("m7"), "m0", "a streamed reply's turn too");
        for start in 1..rows.len() {
            let mut turns = Turns::default();
            for at in start..rows.len() {
                let items = live(&mut turns, &rows[at], TURNS[at]);
                assert!(items.iter().all(|item| item.record.turn.as_deref() == Some(TURNS[at])), "from m{start}, m{at}: {items:?}");
            }
        }
    }
}
