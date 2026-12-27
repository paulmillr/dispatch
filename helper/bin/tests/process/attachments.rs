//! The original live attachment contracts through current GeneratedAPI; no old wire client.
use super::*;
use std::path::Path;
use std::os::unix::fs::PermissionsExt;
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x00, 0x00, 0x04, 0x08, 0x02, 0x00, 0x00, 0x00, 0x26, 0x93, 0x09, 0x29, 0x00, 0x00, 0x00, 0x10, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x47, 0x0c, 0xc4, 0x71, 0x00, 0xae, 0x93, 0x0f, 0xf1,
    0xd0, 0x5f, 0x23, 0x9e, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

const PI: &str = r#"
import json, os, sys
sys.path.insert(0, sys.argv[1])
from pathlib import Path
from pi_fixture import configure, environment, command
state, home, pi, bridge = Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4], sys.argv[5]
port = json.loads((state / 'endpoint.json').read_text())['port']
configure(state, port, home)
models = json.loads((home / 'models.json').read_text())
for provider in models['providers'].values():
    for model in provider['models']:
        model['input'] = ['text', 'image']
(home / 'models.json').write_text(json.dumps(models))
os.chdir(state / 'work')
os.execvpe(pi, command(pi, '--extension', bridge), environment(state, port, home))
"#;

pub(super) struct Client { pub(super) app: App, pub(super) serial: u64 }
impl Client {
    fn new() -> Self { Self { app: App::new(), serial: 0 } }
    fn ask<C: Call>(&mut self, params: Vec<u8>) -> Result<C::Result, Outcome> {
        self.serial += 1;
        self.app.call(self.serial, C::PART, C::ID, params);
        let Envelope::Result(r) = self.app.take(|e| matches!(e, Envelope::Result(r) if r.call == self.serial)) else { unreachable!() };
        match r.outcome { Outcome::Ok(bytes) => Ok(C::read_result(&bytes).expect("typed result")), other => Err(other) }
    }
    pub(super) fn call<C: Call>(&mut self, params: Vec<u8>) -> C::Result { self.ask::<C>(params).unwrap_or_else(|e| panic!("{}: {e:?}", C::NAME)) }
    fn put(&mut self, name: &str, bytes: &[u8]) -> api::ChatAttachment {
        let stored = self.call::<commands::ChatAttachmentPut>(api::ChatAttachmentPutParams { name: name.into(), bytes: bytes.to_vec() }.encoded());
        assert_eq!(stored.size, bytes.len() as u64);
        stored
    }
    pub(super) fn open(&mut self) -> u32 {
        // The scene's tmux runs at the default location, which is opened only when found (mux.find).
        let found = self.call::<commands::MuxFind>(api::MuxFindParams { kind: api::MuxKind::TMUX, key: String::new() }.encoded());
        self.call::<commands::MuxOpen>(api::MuxOpenParams { features: None, object: 10, key: api::MuxKey::Backend(api::MuxKeyBackend{id:found.id}) }.encoded());
        let Envelope::Notify(n)=self.app.take(|e| matches!(e,Envelope::Notify(n)
            if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(v))) if v.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).any(|p|p.chat.is_some())))) else {unreachable!()};
        let Some(Notify::Mux(notify::Mux::Tree(v)))=Notify::read(n.part,n.notify,&n.data) else {unreachable!()};
        let chat=v.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find_map(|p|p.chat).unwrap();
        for (object,key) in [(2,api::ChatKey::Chat(api::ChatKeyChat{chat})),(3,api::ChatKey::Open(api::ChatKeyOpen{chat}))] {
            self.call::<commands::ChatOpen>(api::ChatOpenParams{object,key}.encoded());
        }
        self.idle(); chat
    }
    fn idle(&mut self) {
        self.app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==2 && v.listing.as_ref().is_some_and(|v|!v.value.busy))));
    }
    /// The user record with `text` and `blocks`; an empty path is a native image, which keeps only its data.
    fn records(&mut self,text:&str, blocks: &[(bool, String, String)]) {
        let expected=blocks.iter().map(|(image,path,name)|api::ChatContent::File(api::ChatContentFile{image:*image,
            path:(!path.is_empty()).then(||path.as_bytes().to_vec()),name:(!path.is_empty()).then(||name.clone()),..Default::default()})).collect::<Vec<_>>();
        let Envelope::Notify(n)=self.app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==3 && v.records.as_ref().is_some_and(|v|v.records.iter().any(|r|r.text==text && r.content==expected))))) else {unreachable!()};
        let Some(Notify::Chat(notify::Chat::Records(v)))=Notify::read(n.part,n.notify,&n.data) else {unreachable!()};
        let records=v.records.unwrap();
        let record=records.records.iter().rev().find(|r|r.text==text && r.content==expected).unwrap();
        assert_eq!(record.content,expected);
    }
    pub(super) fn send(&mut self, chat:u32,text:&str,attachments:Vec<Vec<u8>>) -> Result<api::ChatSent,Outcome> {
        self.ask::<commands::ChatSend>(api::ChatSendParams{chat,text:text.into(),mode:api::ChatMode::PROMPT,attachments}.encoded())
    }
}
fn checkout()->PathBuf {Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()}
fn tool(name:&str)->PathBuf {
    std::env::var_os(format!("DISPATCH_TEST_{}",name.to_uppercase())).map(PathBuf::from).unwrap_or_else(|| {
        let local=checkout().join("build/test-tools/bin").join(name); if local.exists(){local}else{name.into()}
    })
}
pub(super) fn scene(client:&Client, agent:&str)->Scene {
    let root=&client.app.root;
    let tmux=isolation::tool("tmux");
    unsafe extern "C" {fn getuid()->u32;}
    let socket=root.join(format!("tmux/tmux-{}/default",unsafe{getuid()}));
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(socket.parent().unwrap()).unwrap();
    let state=root.join("state");
    let scripts=checkout().join("scripts");
    let fixture=Command::new("/usr/bin/python3").arg(scripts.join("claude_fixture.py")).args(["serve","--state"]).arg(&state).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let scene=Scene{tmux:tmux.clone(),socket:socket.clone(),fixture};
    let start=Instant::now();
    for _ in 0.. {
        if std::fs::read_to_string(state.join("endpoint.json")).is_ok_and(|s|!s.contains("\"port\": 0")){break}
        assert!(start.elapsed()<Duration::from_secs(20),"fixture did not start");io::wait(&[],Some(100));
    }
    let mut launch=Command::new(&tmux);
    launch.args(["-f", "/dev/null"]).arg("-S").arg(&socket).args(["new-session","-d","-s","attach","-x","160","-y","48"]).arg("/usr/bin/python3");
    if agent=="claude" {launch.arg(scripts.join("claude_fixture.py")).args(["launch","--state"]).arg(&state).args(["--integration","--claude"]).arg(tool(agent));}
    else {
        std::fs::write(root.join("pi.py"),PI).unwrap();
        launch.arg(root.join("pi.py")).arg(&scripts).arg(&state).arg(root.join("pi-home")).arg(tool(agent)).arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/parts/chat/pi.js"));
    }
    assert!(launch.env("HOME",root).env_remove("TMUX").status().unwrap().success());scene
}
fn denied<T:std::fmt::Debug>(answer:Result<T,Outcome>) {assert!(matches!(answer,Err(Outcome::Error(ref e)) if e.starts_with("permission_denied:")),"{answer:?}");}
/// The fixture's request log once it holds `needle`: the agent may write its transcript before it asks the model.
pub(super) fn requested(client:&Client,needle:&str,what:&str)->String {
    let start=Instant::now();
    loop {
        let requests=std::fs::read_to_string(client.app.root.join("state/requests.jsonl")).unwrap_or_default();
        if requests.contains(needle){return requests}
        assert!(start.elapsed()<Duration::from_secs(20),"{what}: {requests}");io::wait(&[],Some(100));
    }
}
/// Refused as invalid: a coded `invalid_input:` failure, or the queue's plain InvalidInput (`queue.rs` `valid`).
fn invalid<T:std::fmt::Debug>(answer:Result<T,Outcome>) {assert!(matches!(answer,Err(Outcome::Error(ref e)) if e.starts_with("invalid_input:")||e==&std::io::Error::from(std::io::ErrorKind::InvalidInput).to_string()),"{answer:?}");}

#[test]
fn stored_copies_are_private_and_read_back_only_for_their_feature() {
    let mut c=Client { app: App::peer(true), serial: 0 };
    let put = api::ChatAttachmentPutParams{name:"a.png".into(),bytes:PNG.to_vec()}.encoded();
    denied(c.ask::<commands::ChatAttachmentPut>(put));
    let capabilities=vec!["agent.inspect".into(),"agent.submit".into()];
    assert_eq!(c.call::<commands::PermissionSet>(api::PermissionGrant{capabilities:capabilities.clone()}.encoded()),api::PermissionGrant{capabilities});
    let image=c.put("../../Screen Shot $(id)\u{202e}.png",PNG);
    assert_eq!((image.name.clone(),image.image,image.size),("Screen Shot $(id).png".into(),true,PNG.len() as u64));
    let path=PathBuf::from(String::from_utf8(image.path.clone()).unwrap());
    assert!(path.ends_with("Screen_Shot_id_.png"));
    let root=c.app.root.join(".dispatch/attachments");
    assert!(path.starts_with(&root));
    let text=c.put("notes.png",b"not really a png");assert!(!text.image);
    let mode=|p:&Path|std::fs::metadata(p).unwrap().permissions().mode()&0o777;
    assert_eq!((mode(&root),mode(path.parent().unwrap()),mode(&path)),(0o700,0o700,0o600));
    let read=c.call::<commands::FilesRead>(api::FilesReadParams{object:40,path:image.path,offset:0,length:None,revision:None,blob:None}.encoded());
    assert_eq!(read.path, path.as_os_str().as_encoded_bytes());
    let Envelope::Notify(n)=c.app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Files(notify::Files::Chunk(v))) if v.object==40))) else {unreachable!()};
    let Some(Notify::Files(notify::Files::Chunk(chunk)))=Notify::read(n.part,n.notify,&n.data) else {unreachable!()};
    assert_eq!(chunk.data,PNG);
    invalid(c.ask::<commands::ChatAttachmentPut>(api::ChatAttachmentPutParams{name:"a.txt".into(),bytes:Vec::new()}.encoded()));
    invalid(c.ask::<commands::ChatAttachmentPut>(api::ChatAttachmentPutParams{name:"a.bin".into(),bytes:vec![1; (8<<20)+1]}.encoded()));
    // Current permission grants replace the retired hello feature negotiation.
    let text_path=PathBuf::from(String::from_utf8(text.path.clone()).unwrap());
    for path in [c.app.root.join("x.txt"),PathBuf::from("relative.txt"),text_path.parent().unwrap().join("../a")] {
        denied(c.ask::<commands::FilesRead>(api::FilesReadParams{object:41,path:path.as_os_str().as_encoded_bytes().to_vec(),..Default::default()}.encoded()));
    }
    std::fs::remove_file(&text_path).unwrap();
    assert!(matches!(c.ask::<commands::FilesRead>(api::FilesReadParams{object:42,path:text.path,..Default::default()}.encoded()),Err(Outcome::Error(e)) if e.contains("No such file")||e.contains("not_found")));
    c.call::<commands::PermissionSet>(api::PermissionGrant::default().encoded());
    denied(c.ask::<commands::FilesRead>(api::FilesReadParams{object:43,path:path.as_os_str().as_encoded_bytes().to_vec(),..Default::default()}.encoded()));
    c.app.end();
}
#[test]
#[ignore="needs real Claude Code and tmux against the existing localhost fixture"]
fn claude_code_gets_the_image_attached_and_the_file_as_a_path_line() {
    let mut c=Client::new();let _scene=scene(&c,"claude");
    let image=c.put("diagram.png",PNG);let file=c.put("notes.txt",b"Sam Example's notes\n");assert!(!file.image);
    let image_path=String::from_utf8(image.path.clone()).unwrap();let file_path=String::from_utf8(file.path.clone()).unwrap();
    let chat=c.open();
    invalid(c.ask::<commands::ChatQueueAdd>(api::ChatQueueAddParams{chat,text:"/compact".into(),mode:api::ChatMode::PROMPT,command:true,attachments:vec![image.path.clone()]}.encoded()));
    // A path outside the attachments folder is refused (`attachments.rs` `stored`).
    let outside=c.send(chat,"x",vec![c.app.root.join("x.png").as_os_str().as_encoded_bytes().to_vec()]);
    assert!(matches!(outside,Err(Outcome::Error(ref e)) if e==&std::io::Error::from(std::io::ErrorKind::PermissionDenied).to_string()),"{outside:?}");
    c.send(chat,"Describe these",vec![image.path.clone(),file.path.clone()]).unwrap();
    // Claude Code attaches the pasted image path natively ([Image #1]); its transcript keeps only the image data.
    c.records("Describe these",&[(true,String::new(),String::new()),(false,file_path.clone(),"notes.txt".into())]);
    let requests=requested(&c,&format!("[Image #1] Describe these\\n{file_path}"),"the image attached, the file as a path line");
    assert!(requests.contains("\"type\": \"image\"")||requests.contains("\"type\":\"image\""),"no image block sent");
    assert!(!requests.contains(&format!("{image_path}\\n"))&&!requests.contains(&format!("{image_path}\"")),"no image path line");
    c.idle();
    let queued=c.call::<commands::ChatQueueAdd>(api::ChatQueueAddParams{chat,text:String::new(),mode:api::ChatMode::PROMPT,command:false,attachments:vec![image.path.clone()]}.encoded());
    assert!(!queued.editable);assert_eq!(queued.preview,vec![api::ChatPreview::Attachment(api::ChatPreviewAttachment{kind:"image".into()})]);
    c.records("",&[(true,String::new(),String::new())]);c.idle();
    c.send(chat,"",vec![file.path]).unwrap();c.records("",&[(false,file_path.clone(),"notes.txt".into())]);
    let requests=requested(&c,&format!("\"{file_path}\""),"the path alone");assert!(!requests.contains(&format!("```\\n{file_path}")),"a path alone is not fenced");c.app.end();
}
#[test]
#[ignore="needs real Pi and tmux against the existing localhost fixture"]
fn pi_gets_the_image_as_a_path_line() {
    let mut c=Client::new();let _scene=scene(&c,"pi");let image=c.put("diagram.png",PNG);let path=String::from_utf8(image.path.clone()).unwrap();let chat=c.open();
    c.send(chat,"What is in this picture?",vec![image.path]).unwrap();c.records("What is in this picture?",&[(true,path.clone(),"diagram.png".into())]);
    requested(&c,&format!("What is in this picture?\\n\\n{path}"),"no path line sent");c.app.end();
}
