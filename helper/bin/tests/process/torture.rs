//! Chat under disturbance (docs/integrations.md, Queue; test/README.md, Chat torture test): the real agent in tmux
//! against its loopback model, and two devices (two helpers of one account, as a Mac's and a phone's) that send it
//! numbered messages while links end in the middle of a request, helpers are killed or freeze, and readers stall. What
//! the model was asked at the end is the truth, compared with what each device was told:
//! - no message arrives twice;
//! - none is lost in silence: it arrived, or its device was told that it did not, or that nobody can know;
//! - the messages of the queue arrive in the order they were added;
//! - afterwards the chat comes to rest by itself: idle, its queue empty but for messages waiting for the user.
//!
//! The same seed makes the same plan (not the same timing). Run by `test/chat-torture.py`, one agent a process.
use super::*;
use std::collections::BTreeMap;

const PYTHON: &str = "/usr/bin/python3";

/// xorshift64*: the plan's choices.
struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12; self.0 ^= self.0 << 25; self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 { (self.next() >> 16) % n }
    fn chance(&mut self, percent: u64) -> bool { self.below(100) < percent }
}

fn setting(name: &str, otherwise: u64) -> u64 { std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(otherwise) }
fn checkout() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap() }

/// Starts the agent in its pane: its fixture's own launcher, the shipping Codex launcher for Codex.
const LAUNCH: &str = r#"
import os, sys
from pathlib import Path
agent, scripts, state, tools, helper, bridge = sys.argv[1], Path(sys.argv[2]), sys.argv[3], Path(sys.argv[4]), sys.argv[5], sys.argv[6]
os.environ['DISPATCH_HELPER_EXECUTABLE'] = helper
script = {'claude': 'claude_fixture.py', 'codex': 'codex_fixture.py', 'pi': 'pi_fixture.py', 'agy': 'agy_fixture.py', 'grok': 'grok_fixture.py'}[agent]
arguments = {'claude': ['launch', '--integration', '--claude', str(tools / 'claude')], 'codex': ['launch', '--dispatch', '--codex', str(tools / 'codex')],
             'pi': ['--pi', str(tools / 'pi'), '--extension', bridge], 'agy': ['launch', '--agy', str(tools / 'agy')], 'grok': ['launch', '--grok', str(tools / os.environ.get('DISPATCH_TEST_GROK', 'grok'))]}[agent]
if agent == 'grok' and os.environ.get('DISPATCH_TEST_SCREEN') == 'minimal': arguments.append('--minimal')
os.execv(sys.executable, [sys.executable, str(scripts / script), *arguments, '--state', state])
"#;

/// The numbered messages the model had in its longest conversation, in order: the user's side only (the fixtures' replies
/// repeat the prompt).
const TRUTH: &str = r#"
import json, re, sys
from pathlib import Path
def texts(value):
    if isinstance(value, str): return [value]
    if isinstance(value, list): return [t for v in value for t in texts(v)]
    if isinstance(value, dict): return [value['text']] if isinstance(value.get('text'), str) else texts(value.get('content', []))
    return []
best, merged = [], set()
log = Path(sys.argv[1]) / 'requests.jsonl'
for line in log.read_text().splitlines() if log.exists() else []:
    record = json.loads(line)
    # Grok asks for a next message to suggest with the whole conversation in one text.
    if record.get('scenario') == 'suggestion': continue
    body = record.get('body') or record
    turns = body.get('messages') or body.get('input') or body.get('contents') or []
    said = []
    for turn in turns:
        if isinstance(turn, dict) and turn.get('role') == 'user':
            for text in texts(turn.get('content', turn.get('parts', []))):
                # Claude asks for a title with the session so far in one text.
                if '<session>' in text: continue
                found = re.findall(r'torture-(\d+)-end', text)
                said += found
                if len(found) > 1 and 'torture-' in re.sub(r'\s+', '', re.sub(r'<[^>]*>', '', text)): merged.add('+'.join(found))
    if len(said) >= len(best): best = said
print(' '.join(best) + '|' + ' '.join(sorted(merged)))
"#;

/// `DISPATCH_TORTURE_TRACE=1`: prints each change of a device's chat state, to read a failure by.
fn trace() -> bool { std::env::var_os("DISPATCH_TORTURE_TRACE").is_some() }
fn clock() -> f64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// What a device was told about a message.
#[derive(Clone, Debug, PartialEq)]
enum Told { Nothing, Queued, Sent, Refused(String), Unknown(String) }

struct Message { queued: bool, told: Told, added: Option<usize>, again: bool }

/// One device: its helper on the account's folder, and what that says of the chat.
struct Device {
    app: App,
    calls: u64,
    chat: Option<u32>,
    value: Option<api::ChatValue>,
    /// Its open records and the menu asked for.
    records: Vec<api::ChatRecord>,
    catalog: Option<api::ChatCatalog>,
    ended: bool,
}

impl Device {
    fn start(root: &std::path::Path) -> Self {
        let mut child = App::launch(root, true);
        // The next device takes the name.
        let _ = std::fs::hard_link(root.join("helper.log"), root.join(format!("helper-{}.log", child.id())));
        let (input, output) = (child.stdin.take(), child.stdout.take().unwrap());
        io::nonblocking(output.as_raw_fd()).unwrap();
        // The test owns the account's folder: a device's end leaves it (`App`'s drop removes its own root).
        let app = App { child, input, output, bytes: Vec::new(), received: Some(0), records: VecDeque::new(), root: root.join("no-such-device") };
        Self { app, calls: 0, chat: None, value: None, records: Vec::new(), catalog: None, ended: false }
    }

    /// Reads for `time`, or until the helper ends.
    fn pump(&mut self, time: Duration) {
        let until = Instant::now() + time;
        while !self.ended {
            let now = Instant::now();
            if now >= until { return }
            if !io::wait(&[(self.app.output.as_raw_fd(), false)], Some((until - now).as_millis().min(20) as u64))[0].0 { continue }
            let mut bytes = [0; 1 << 16];
            let n = match self.app.output.read(&mut bytes) {
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => continue,
                Err(_) | Ok(0) => { self.ended = true; return }
                Ok(n) => n,
            };
            self.app.bytes.extend_from_slice(&bytes[..n]);
            self.say_received(n as u64);
            for envelope in envelopes(&mut self.app.bytes).unwrap() {
                let Envelope::Notify(n) = &envelope else { self.app.records.push_back(envelope); continue };
                match Notify::read(n.part, n.notify, &n.data) {
                    Some(Notify::Chat(notify::Chat::Listing(v))) if v.object == 2 => {
                        let value = v.listing.map(|l| l.value);
                        if trace() {
                            let told = |v: &Option<api::ChatValue>| v.as_ref().map(|v| (v.busy, v.activity.clone(), v.attention.clone(), v.dialog.clone(),
                                v.queue.iter().map(|q| (q.id[q.id.len() - 4..].to_owned(), q.revision, q.paused.map(|p| p.0), q.error.clone())).collect::<Vec<_>>()));
                            if told(&self.value) != told(&value) { println!("TRACE {:.2} helper {} {:?}", clock(), self.app.child.id(), told(&value)); }
                        }
                        self.value = value;
                    }
                    Some(Notify::Chat(notify::Chat::Records(v))) if v.object == 4 => self.records = v.records.map_or(Vec::new(), |r| r.records),
                    Some(Notify::Chat(notify::Chat::Catalog(v))) => self.catalog = v.catalog,
                    Some(Notify::Mux(notify::Mux::Tree(v))) =>
                        self.chat = v.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find_map(|p| p.chat).or(self.chat),
                    _ => {}
                }
            }
        }
    }

    /// The link's heartbeat; a helper that is gone takes none.
    fn say_received(&mut self, bytes: u64) {
        let total = self.app.received.unwrap_or(0) + bytes;
        self.app.received = Some(total);
        let notify = Notify::Ssh(notify::Ssh::Received(api::SshReceived { bytes: total }));
        let (part, id) = notify.id();
        let mut frame = Vec::new();
        messages::wire::sized(&mut frame, |out| Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() }).write(out));
        self.write(&frame);
    }
    fn write(&mut self, frame: &[u8]) -> bool {
        let done = self.app.input.as_mut().is_some_and(|input| input.write_all(frame).is_ok());
        self.ended |= !done;
        done
    }

    fn ask(&mut self, part: u16, command: u16, params: Vec<u8>) -> u64 {
        self.calls += 1;
        let mut frame = Vec::new();
        messages::wire::sized(&mut frame, |out| Envelope::Call(EnvelopeCall { route: 0, call: self.calls, part, command, params }).write(out));
        self.write(&frame);
        self.calls
    }
    fn answer(&mut self, call: u64, limit: Duration) -> Option<Outcome> {
        let until = Instant::now() + limit;
        loop {
            if let Some(at) = self.app.records.iter().position(|e| matches!(e, Envelope::Result(r) if r.call == call)) {
                let Some(Envelope::Result(r)) = self.app.records.remove(at) else { unreachable!() };
                return Some(r.outcome);
            }
            if self.ended || Instant::now() >= until { return None }
            self.pump(Duration::from_millis(10));
        }
    }
    fn done(&mut self, part: u16, command: u16, params: Vec<u8>) -> Result<Vec<u8>, String> {
        let call = self.ask(part, command, params);
        match self.answer(call, Duration::from_secs(30)) { Some(Outcome::Ok(bytes)) => Ok(bytes), other => Err(format!("{other:?}")) }
    }

    /// The agent's chat open and its state known; false when it did not come within `limit`.
    fn open(&mut self, limit: Duration) -> bool {
        let until = Instant::now() + limit;
        let all = api::permission_capability_names::ALL.iter().map(|name| (*name).to_owned()).collect();
        if self.done(commands::PermissionSet::PART, commands::PermissionSet::ID, api::PermissionGrant { capabilities: all }.encoded()).is_err() { return false }
        let found = api::MuxFindParams { kind: api::MuxKind::TMUX, key: String::new() }.encoded();
        // A server that only just started can refuse its session list.
        let found = loop {
            match self.done(commands::MuxFind::PART, commands::MuxFind::ID, found.clone()) {
                Ok(found) => break found,
                Err(why) => { println!("the tmux server was not opened: {why}"); if self.ended || Instant::now() >= until { return false } self.pump(Duration::from_millis(200)); }
            }
        };
        let id = commands::MuxFind::read_result(&found).unwrap().id;
        let key = api::MuxKey::Backend(api::MuxKeyBackend { id });
        if self.done(commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 10, key }.encoded()).is_err() { return false }
        while self.chat.is_none() {
            if self.ended || Instant::now() >= until { return false }
            self.pump(Duration::from_millis(20));
        }
        while self.value.is_none() {
            if self.ended || Instant::now() >= until { return false }
            let chat = self.chat.unwrap();
            let key = api::ChatKey::Chat(api::ChatKeyChat { chat });
            let asked = self.done(commands::ChatOpen::PART, commands::ChatOpen::ID, api::ChatOpenParams { object: 2, key }.encoded());
            if let (Err(why), true) = (&asked, trace()) { println!("TRACE {:.2} chat.open {chat}: {why}", clock()); }
            self.pump(Duration::from_millis(100));
        }
        true
    }

    fn send(&mut self, text: String, mode: api::ChatMode) -> u64 {
        let params = api::ChatSendParams { chat: self.chat.unwrap(), text, mode, ..Default::default() };
        self.ask(commands::ChatSend::PART, commands::ChatSend::ID, params.encoded())
    }
    fn queue(&mut self, text: String) -> u64 {
        let params = api::ChatQueueAddParams { chat: self.chat.unwrap(), text, mode: api::ChatMode::PROMPT, ..Default::default() };
        self.ask(commands::ChatQueueAdd::PART, commands::ChatQueueAdd::ID, params.encoded())
    }

    fn signal(&self, signal: i32) { unsafe { kill(self.app.child.id() as i32, signal); } }
    fn end(&mut self, hard: bool) {
        if hard { self.signal(9) } else { self.app.input.take(); }
        let began = Instant::now();
        let until = Instant::now() + Duration::from_secs(15);
        while self.app.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < until, "a helper did not end with its input");
            self.pump(Duration::from_millis(5));
        }
        if trace() && !hard { println!("TRACE {:.2} helper {} closed in {:?}", clock(), self.app.child.id(), began.elapsed()); }
        self.ended = true;
    }
}

struct Running(Child);
impl Drop for Running { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

struct Terminal { tmux: PathBuf, socket: PathBuf }
impl Terminal {
    fn run(&self, arguments: &[&std::ffi::OsStr]) -> std::process::Output {
        Command::new(&self.tmux).arg("-S").arg(&self.socket).args(arguments).env_remove("TMUX").output().unwrap()
    }
    fn screen(&self) -> String { String::from_utf8_lossy(&self.run(&["capture-pane".as_ref(), "-p".as_ref(), "-t".as_ref(), "torture".as_ref()]).stdout).into_owned() }
}
impl Drop for Terminal { fn drop(&mut self) { self.run(&["kill-server".as_ref()]); } }

/// The account the devices share, with the agent running in tmux.
struct Account { root: PathBuf, state: PathBuf, terminal: Terminal, _server: Running, _keeper: App }
impl Account {
    fn new(agent: &str) -> Self {
        Self::with(agent, match agent { "codex" => "codex_fixture.py", "agy" => "agy_fixture.py", "grok" => "grok_fixture.py", _ => "claude_fixture.py" })
    }
    /// With the model `fixture` serves.
    fn with(agent: &str, fixture: &str) -> Self {
        unsafe extern "C" { fn getuid() -> u32; }
        // Its own helper keeps nothing open: the folder is what it is for.
        let mut keeper = App::peer(true);
        keeper.input.take();
        let root = keeper.root.clone();
        let (scripts, state, tools) = (checkout().join("scripts"), root.join("state"), checkout().join("build/test-tools/bin"));
        let mut serve = Command::new(PYTHON);
        serve.arg(scripts.join(fixture)).args(["serve", "--delay", "0.01", "--state"]).arg(&state);
        if agent == "codex" { serve.args(["--no-hooks", "--codex"]).arg(tools.join("codex")); }
        let server = Running(serve.stdout(Stdio::null()).stderr(std::fs::File::create(root.join("model.log")).unwrap()).spawn().unwrap());
        let until = Instant::now() + Duration::from_secs(30);
        while !std::fs::read_to_string(state.join("endpoint.json")).is_ok_and(|s| !s.contains("\"port\": 0")) {
            assert!(Instant::now() < until, "the model did not start"); io::wait(&[], Some(20));
        }
        std::fs::write(root.join("launch.py"), LAUNCH).unwrap();
        let tmux = isolation::tool("tmux");
        let socket = root.join(format!("tmux/tmux-{}/default", unsafe { getuid() }));
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(socket.parent().unwrap()).unwrap();
        let mut start = Command::new(&tmux);
        start.args(["-f", "/dev/null"]).arg("-S").arg(&socket).args(["new-session", "-d", "-s", "torture", "-x", "140", "-y", "44", PYTHON])
            .arg(root.join("launch.py")).arg(agent).arg(&scripts).arg(&state).arg(&tools).arg(App::helper())
            .arg(checkout().join("helper/bin/src/parts/chat/pi.js"))
            .env("HOME", &root).env("DISPATCH_TEST_ROOT", &root).env_remove("TMUX").env_remove("TMUX_PANE");
        for name in ["CODEX_HOME", "CLAUDE_CONFIG_DIR", "PI_CODING_AGENT_DIR"] { start.env_remove(name); }
        assert!(start.status().unwrap().success(), "tmux did not start");
        Self { root, state, terminal: Terminal { tmux, socket }, _server: server, _keeper: keeper }
    }

    /// What the model was asked, in order, and the prompts that came as more than one message in one.
    fn truth(&self) -> (Vec<usize>, String) {
        let out = Command::new(PYTHON).args(["-I", "-c", TRUTH]).arg(&self.state).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let out = String::from_utf8(out.stdout).unwrap();
        let (asked, merged) = out.trim_end().split_once('|').unwrap();
        (asked.split_whitespace().map(|n| n.parse().unwrap()).collect(), merged.to_owned())
    }
}

fn code(error: &str) -> String { error.split_once(':').map_or("uncoded", |(code, _)| code).chars().take(40).collect() }

fn torture(agent: &str) {
    let (seed, rounds) = (setting("DISPATCH_TORTURE_SEED", 1), setting("DISPATCH_TORTURE_ROUNDS", 30));
    let calm = std::env::var_os("DISPATCH_TORTURE_CALM").is_some();
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let account = Account::new(agent);
    let mut devices = [Device::start(&account.root), Device::start(&account.root)];
    for device in &mut devices { assert!(device.open(Duration::from_secs(setting("DISPATCH_TORTURE_OPEN", 90))), "the agent's chat did not open (chat {:?}, state {}, ended {}):\n{}\n{}", device.chat, device.value.is_some(), device.ended,
        account.terminal.screen(), std::fs::read_to_string(account.root.join("helper.log")).unwrap_or_default()); }
    let mut messages: Vec<Message> = Vec::new();
    let mut added = 0;
    let mut disturbed = BTreeMap::<String, usize>::new();
    // The user's answer to a queue that waits for them: the thread shows the message, so it goes; else it is sent again.
    // Nobody answers within a few seconds, and what the helper can settle itself it has settled by then.
    // A message cut off while it was typed into the agent's prompt itself, not from the queue, holds the queue back: no
    // helper can tell it from the user's own text. The queue says so, and the user presses Return there.
    let resolve = |devices: &mut [Device; 2], messages: &[Message], asked: &mut usize, since: &mut Option<(String, Instant)>| {
        let Some(value) = devices[0].value.clone() else { return };
        let held = value.queue.first().filter(|item| item.paused.is_none()).and_then(|item| Some((item.id.clone(), item.error.as_deref()?
            .strip_prefix("terminal_draft: ")?.split_once("“torture-")?.1.split_once("-end”")?.0.parse::<usize>().ok()?)));
        if let Some((id, number)) = held && messages.get(number).is_some_and(|m| !m.queued && matches!(m.told, Told::Unknown(_))) {
            if since.as_ref().is_none_or(|(of, _)| *of != id) { *since = Some((id, Instant::now())); }
            if since.as_ref().unwrap().1.elapsed() < Duration::from_secs(4) { return }
            *since = None;
            *asked += 1;
            println!("TORTURE {agent} {seed} left {number} in the prompt: sent in the terminal");
            account.terminal.run(&["send-keys".as_ref(), "-t".as_ref(), "torture".as_ref(), "Enter".as_ref()]);
            return
        }
        let Some(item) = value.queue.first().filter(|item| item.paused.is_some()) else { *since = None; return };
        if since.as_ref().is_none_or(|(id, _)| *id != item.id) { *since = Some((item.id.clone(), Instant::now())); }
        if since.as_ref().unwrap().1.elapsed() < Duration::from_secs(4) { return }
        *since = None;
        let Some(api::ChatPreview::Text(text)) = item.preview.first() else { return };
        let Some(number) = text.text.strip_prefix("torture-").and_then(|t| t.strip_suffix("-end")).and_then(|n| n.parse::<usize>().ok()) else { return };
        *asked += 1;
        let text = (!account.truth().0.contains(&number)).then(|| text.text.clone());
        let held = account.terminal.screen().lines().rev().take(12).any(|line| line.contains(&format!("torture-{number}-end")) && line.trim_start().starts_with(['❯', '>']));
        if trace() { println!("TRACE {:.2} the user is asked about {number}", clock()); }
        println!("TORTURE {agent} {seed} asked about {number} ({:?}): {}{}", item.paused, if text.is_some() { "sent again" } else { "it had arrived" },
                 if held { ", its text in the prompt" } else { "" });
        let params = api::ChatQueueEditParams { chat: devices[0].chat.unwrap(), item: item.id.clone(), revision: item.revision, text, ..Default::default() };
        let call = devices[0].ask(commands::ChatQueueEdit::PART, commands::ChatQueueEdit::ID, params.encoded());
        let _answered = devices[0].answer(call, Duration::from_secs(20));
    };
    let (mut asked, mut paused_since) = (0, None);
    // A warm-up message, sent undisturbed until taken: Pi's bridge and a fresh Codex refuse at first ("not ready").
    let ready = Instant::now() + Duration::from_secs(60);
    loop {
        let call = devices[0].send("Say hello".into(), api::ChatMode::PROMPT);
        match devices[0].answer(call, Duration::from_secs(40)) {
            Some(Outcome::Ok(bytes)) if api::ChatSent::decode(&bytes).is_some_and(|s| s.written) => break,
            other => assert!(Instant::now() < ready, "no message was taken: {other:?}\n{}", account.terminal.screen()),
        }
        devices[0].pump(Duration::from_millis(500));
    }
    // Until the agent has named its conversation a queue lives in its helper's memory (the apps keep a copy meanwhile).
    let named = Instant::now() + Duration::from_secs(30);
    while devices.iter().any(|d| d.value.as_ref().is_none_or(|v| v.conversation.is_none() || v.busy)) {
        assert!(Instant::now() < named, "the conversation was not named: {:?}", devices.iter().map(|d| d.value.as_ref().map(|v| (v.conversation.clone(), v.busy, v.setup.clone()))).collect::<Vec<_>>());
        for device in &mut devices {
            device.pump(Duration::from_millis(50));
            // A Pi that registers only now gets a chat of its own: the pane's, which the apps follow.
            if device.value.is_none() { assert!(device.open(Duration::from_secs(12)), "its new chat did not open"); }
        }
    }

    for round in 0..rounds {
        let at = random.below(2) as usize;
        let number = messages.len();
        let text = format!("torture-{number}-end");
        let value = devices[at].value.clone().unwrap_or_default();
        let (busy, waiting) = (value.busy, !value.queue.is_empty());
        let device = &mut devices[at];
        // As the apps route (`ChatSendContext.route`): directly to an idle agent with nothing queued, else the queue; now
        // and then into the running turn.
        let how = if busy && random.chance(20) { "steer" } else if !busy && !waiting && random.chance(60) { "send" } else { "queue" };
        let call = match how {
            "steer" => device.send(text.clone(), api::ChatMode::STEER),
            "send" => device.send(text.clone(), api::ChatMode::PROMPT),
            _ => device.queue(text.clone()),
        };
        messages.push(Message { queued: how == "queue", told: Told::Nothing, added: None, again: false });
        let only = std::env::var("DISPATCH_TORTURE_ONLY").ok();
        let what = if calm { "none" } else if let Some(only) = &only { ["none", only.as_str()][random.below(2) as usize] } else { ["none", "none", "none", "kill", "kill", "leave", "freeze", "stall"][random.below(8) as usize] };
        *disturbed.entry(what.to_owned()).or_default() += 1;
        let moment = Duration::from_millis(random.below(120));
        if trace() { println!("TRACE {:.2} round {round}: {how} {number} through helper {}, {what}", clock(), device.app.child.id()); }
        match what {
            "kill" => { device.pump(moment); device.end(true); }
            "leave" => { device.pump(moment); device.end(false); }
            // The machine sleeps for a moment, its helper with it.
            "freeze" => { device.pump(moment); device.signal(19 - 2 * i32::from(cfg!(target_os = "macos"))); std::thread::sleep(Duration::from_millis(300)); device.signal(if cfg!(target_os = "macos") { 19 } else { 18 }); }
            "stall" => std::thread::sleep(Duration::from_millis(400)),
            _ => {}
        }
        let answer = device.answer(call, Duration::from_secs(45));
        messages[number].told = match answer {
            None => Told::Unknown("link".into()),
            Some(Outcome::Ok(_)) if how == "queue" => { messages[number].added = Some(added); added += 1; Told::Queued }
            Some(Outcome::Ok(bytes)) => match api::ChatSent::decode(&bytes) {
                Some(sent) if sent.written => Told::Sent,
                Some(sent) if sent.uncertain => Told::Unknown("uncertain".into()),
                Some(sent) => {
                    println!("TORTURE {agent} {seed} refusal {how} {number} after {what}: {:?}", sent.reason);
                    Told::Refused(code(&sent.reason.unwrap_or_default()))
                }
                None => panic!("an answer that does not read"),
            },
            Some(Outcome::Error(error)) => {
                println!("TORTURE {agent} {seed} refusal {how} {number} after {what}: {error}");
                if code(&error) == "uncertain" { Told::Unknown("uncertain".into()) } else { Told::Refused(code(&error)) }
            }
            Some(other) => panic!("round {round}: {other:?}"),
        };
        if devices[at].ended {
            std::thread::sleep(Duration::from_millis(random.below(400)));
            devices[at] = Device::start(&account.root);
            assert!(devices[at].open(Duration::from_secs(60)), "round {round}: the chat did not open again\n{}", account.terminal.screen());
        }
        // The user of a composer message nobody could account for: its draft came back, the thread does not show it, so they
        // press Send again, once.
        if messages[number].told == Told::Unknown("link".into()) && how == "send" {
            for device in &mut devices { device.pump(Duration::from_millis(1500)); }
            if !account.truth().0.contains(&number) {
                let call = devices[at].send(text, api::ChatMode::PROMPT);
                let told = devices[at].answer(call, Duration::from_secs(45));
                println!("TORTURE {agent} {seed} again {number} after {what}: {}", match &told { Some(Outcome::Error(error)) => error.clone(), Some(Outcome::Ok(_)) => "taken".into(), other => format!("{other:?}") });
                messages[number].again = true;
                if let Some(Outcome::Ok(bytes)) = told && api::ChatSent::decode(&bytes).is_some_and(|sent| sent.written) { messages[number].told = Told::Sent; }
            }
        }
        let pause = random.below(500);
        for device in &mut devices { device.pump(Duration::from_millis(pause / 2)); }
        resolve(&mut devices, &messages, &mut asked, &mut paused_since);
    }

    // Rest: nothing disturbs it any more, and nobody helps.
    let started = Instant::now();
    let mut quiet = Instant::now();
    let left = loop {
        for device in &mut devices { device.pump(Duration::from_millis(50)); }
        let value = devices[0].value.clone().unwrap_or_default();
        // The head goes first, always: paused, it and what is behind it wait for the user.
        let moving = value.busy || value.queue.first().is_some_and(|item| item.paused.is_none());
        if moving { quiet = Instant::now(); }
        resolve(&mut devices, &messages, &mut asked, &mut paused_since);
        if quiet.elapsed() > Duration::from_secs(3) && (value.queue.is_empty() || asked > messages.len()) { break value }
        assert!(started.elapsed() < Duration::from_secs(120), "seed {seed}: the chat did not come to rest: busy {}, queue {:?}\n{}", value.busy,
                value.queue.iter().map(|i| (&i.preview, i.paused, &i.error)).collect::<Vec<_>>(), account.terminal.screen());
    };
    let (truth, merged) = account.truth();
    let shown = |number: usize| truth.iter().filter(|n| **n == number).count();
    let paused: Vec<usize> = left.queue.iter().filter_map(|item| item.preview.iter().find_map(|p| match p {
        api::ChatPreview::Text(t) => t.text.strip_prefix("torture-")?.strip_suffix("-end")?.parse().ok(), _ => None })).collect();
    let mut wrong = Vec::new();
    if !merged.is_empty() { wrong.push(format!("messages arrived as one: {merged}")); }
    let mut tally = BTreeMap::<String, usize>::new();
    for (number, message) in messages.iter().enumerate() {
        let count = shown(number);
        let word = match &message.told { Told::Refused(code) => format!("refused:{code}"), Told::Unknown(why) => format!("unknown:{why}"), told => format!("{told:?}").to_lowercase() };
        *tally.entry(format!("{word}{}", if count > 0 { "+arrived" } else if paused.contains(&number) { "+asks" } else { "" })).or_default() += 1;
        if count > 1 { wrong.push(format!("message {number} arrived {count} times ({:?})", message.told)); }
        let excused = matches!(message.told, Told::Refused(_) | Told::Unknown(_)) || paused.contains(&number);
        if count == 0 && !excused { wrong.push(format!("message {number} was lost in silence ({:?}, queued {})", message.told, message.queued)); }
        if count > 0 && matches!(message.told, Told::Refused(_)) { wrong.push(format!("message {number} was refused and arrived ({:?})", message.told)); }
    }
    let order: Vec<usize> = truth.iter().filter_map(|n| messages[*n].added).collect();
    if order.windows(2).any(|w| w[0] > w[1]) { wrong.push(format!("the queue arrived out of order: {order:?}")); }
    for (what, count) in &disturbed { println!("TORTURE {agent} {seed} disturbed {what} {count}"); }
    for (what, count) in &tally { println!("TORTURE {agent} {seed} message {what} {count}"); }
    println!("TORTURE {agent} {seed} asked_the_user {asked}");
    println!("TORTURE {agent} {seed} rest_seconds {:.1}", started.elapsed().as_secs_f64());
    let lines = messages.iter().enumerate().map(|(n, m)| format!("{n}: {:?} queued={} arrived={}", m.told, m.queued, shown(n))).collect::<Vec<_>>().join("\n");
    assert!(wrong.is_empty(), "{agent}, seed {seed}:\n{}\n\n{lines}\ntruth {truth:?}\n{}", wrong.join("\n"), account.terminal.screen());
    for device in &mut devices { device.end(false); }
}

#[test] #[ignore = "minutes long, with real Claude Code: test/chat-torture.py"] fn torture_claude() { torture("claude") }
#[test] #[ignore = "minutes long, with real Codex: test/chat-torture.py"] fn torture_codex() { torture("codex") }
#[test] #[ignore = "minutes long, with real Pi: test/chat-torture.py"] fn torture_pi() { torture("pi") }
#[test] #[ignore = "minutes long, with real Antigravity: test/chat-torture.py"] fn torture_agy() { torture("agy") }
#[test] #[ignore = "minutes long, with real Grok: test/chat-torture.py"] fn torture_grok() { torture("grok") }
#[path = "grok.rs"]
mod grok;

/// Real Claude Code's subagent while it works: its task and its tokens, from the files Claude keeps of it.
#[test] #[ignore = "real Claude: test/chat-torture.py"]
fn claude_subagents_show_their_task_and_tokens() {
    let mut case = grok::Case::of(Account::with("claude", "claude_subagent_fixture.py"));
    case.until("its conversation", |device, _| device.value.as_ref().is_some_and(|v| v.conversation.is_some() && v.activity.as_deref() == Some("idle")));
    // Claude 2.1.358 drops what is typed in the first moments after it drew its prompt.
    case.device.pump(Duration::from_secs(2));
    case.send("subagent please");
    case.until("the subagent", |device, _| device.value.as_ref().is_some_and(|v| v.agents == ["general-purpose"] && matches!(&v.subagents[..], [agent]
        if agent.kind == "general-purpose" && agent.name.as_deref() == Some("Look around the harbour") && agent.tokens == Some(180) && agent.started_ms.is_some())));
    case.until("its end", |device, _| device.value.as_ref().is_some_and(|v| !v.busy && v.agents.is_empty() && v.subagents.is_empty()));
    case.device.end(false);
}

/// The newest turn's request as the model got it: its model and effort, and what it was told of its permissions.
const SETTINGS: &str = r#"
import json, re, sys
from pathlib import Path
last = None
for line in (Path(sys.argv[1]) / 'requests.jsonl').read_text().splitlines():
    record = json.loads(line)
    if sys.argv[2] in json.dumps(record['body'].get('input', [])[-3:]): last = record['body']
if last is None: print('none'); sys.exit()
text = json.dumps(last.get('input', []))
told = re.findall(r'sandbox_mode. is .(\S+?).[:. ]|[Aa]pproval policy is currently (\w+)', text)
print(last.get('model'), (last.get('reasoning') or {}).get('effort'), 'tier=' + str(last.get('service_tier')), ' '.join(''.join(t) for t in told[-2:]))
"#;

/// A message sent over Codex's App Server runs as one typed into its terminal would: on the model and with the permissions
/// chosen there a moment before, and it shows there. A model chosen in Chat holds for what is typed in the terminal, and
/// changes nothing else (Codex's fast tier stays off).
#[test] #[ignore = "real Codex: test/chat-torture.py"]
fn codex_takes_what_was_chosen_in_its_terminal() {
    let account = Account::new("codex");
    let mut device = Device::start(&account.root);
    assert!(device.open(Duration::from_secs(90)), "{}", account.terminal.screen());
    let keys = |keys: &[&str]| for key in keys {
        account.terminal.run(&["send-keys".as_ref(), "-t".as_ref(), "torture".as_ref(), key.as_ref()]);
        std::thread::sleep(Duration::from_millis(350));
    };
    let shows = |what: &str| {
        let until = Instant::now() + Duration::from_secs(20);
        while !account.terminal.screen().contains(what) {
            assert!(Instant::now() < until, "the terminal does not show {what:?}:\n{}", account.terminal.screen());
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    // What the model was asked with, once the request came.
    let asked = |text: &str| {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let out = Command::new(PYTHON).args(["-I", "-c", SETTINGS]).arg(&account.state).arg(text).output().unwrap();
            let told = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            // Nothing: the log is not there yet, or its last line is only half written.
            if !told.is_empty() && told != "none" { println!("SETTINGS {text}: {told}"); return told }
            assert!(Instant::now() < until, "{text} was not asked:\n{}", account.terminal.screen());
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let send = |device: &mut Device, text: &str| {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let call = device.send(text.into(), api::ChatMode::PROMPT);
            let answer = device.answer(call, Duration::from_secs(40));
            if matches!(&answer, Some(Outcome::Ok(bytes)) if api::ChatSent::decode(bytes).is_some_and(|s| s.written)) { break }
            assert!(Instant::now() < until, "{answer:?}\n{}", account.terminal.screen());
            device.pump(Duration::from_millis(500));
        }
        let told = asked(text);
        shows(&format!("fixture reply: {text}"));
        told
    };
    assert!(send(&mut device, "settings-one").starts_with("dispatch-fixture "));
    // Half a message of the user's own in Codex's prompt is left alone, and does not hold Chat back.
    if std::env::var_os("DISPATCH_CODEX_INPUT").is_none_or(|v| v != "terminal") {
        keys(&["half a thought"]);
        send(&mut device, "settings-beside-a-draft");
        shows("half a thought");
    }
    keys(&["C-u", "/permissions", "Enter"]);
    shows("Approve for me");
    keys(&["Down", "Enter"]);
    shows("Permission selection requested");
    let told = send(&mut device, "settings-two");
    assert!(told.ends_with("workspace-write"), "the permissions chosen in the terminal hold: {told}");
    keys(&["/model", "Enter"]);
    shows("Select Model and Effort");
    keys(&["Down", "Enter", "Enter"]);
    shows("Model changed to gpt-6.2-sol");
    let told = send(&mut device, "settings-three");
    assert!(told.starts_with("gpt-6.2-sol "), "the model chosen in the terminal holds: {told}");
    let params = api::ChatModelParams { chat: device.chat.unwrap(), model: "gpt-6-luna".into(), effort: Some("medium".into()) };
    let call = device.ask(commands::ChatModel::PART, commands::ChatModel::ID, params.encoded());
    let answer = device.answer(call, Duration::from_secs(40));
    assert!(matches!(&answer, Some(Outcome::Ok(bytes)) if api::ChatSent::decode(bytes).is_some_and(|s| s.written)), "{answer:?}");
    shows("GPT-6 Luna medium ·");
    keys(&["settings-four", "Enter"]);
    let told = asked("settings-four");
    assert!(told.starts_with("gpt-6-luna medium tier=None"), "the model chosen in Chat holds in the terminal, at its own speed: {told}");
    shows("fixture reply: settings-four");
    let told = send(&mut device, "settings-five");
    assert!(told.starts_with("gpt-6-luna medium ") && !told.contains("priority"), "and for what Chat sends: {told}");
    if std::env::var_os("DISPATCH_CODEX_INPUT").is_none_or(|v| v != "terminal") {
        // A menu of Codex's own over the prompt is not in the way. Codex closes it as the model changes.
        keys(&["/permissions", "Enter"]);
        shows("Approve for me");
        let params = api::ChatModelParams { chat: device.chat.unwrap(), model: "gpt-6-luna".into(), effort: Some("low".into()) };
        let call = device.ask(commands::ChatModel::PART, commands::ChatModel::ID, params.encoded());
        let answer = device.answer(call, Duration::from_secs(10));
        assert!(matches!(&answer, Some(Outcome::Ok(bytes)) if api::ChatSent::decode(bytes).is_some_and(|s| s.written)), "{answer:?}");
        shows("GPT-6 Luna low ·");
        let told = send(&mut device, "settings-six");
        assert!(told.starts_with("gpt-6-luna low "), "the model chosen under a menu holds: {told}");
        // Codex can drop the key right after a turn: pressed until its footer says the mode, and the chat too.
        let plan = |device: &mut Device, on: bool| {
            let until = Instant::now() + Duration::from_secs(20);
            loop {
                let shown = account.terminal.screen().contains("Plan mode (");
                let known = device.value.as_ref().is_some_and(|v| (v.mode.as_deref() == Some("plan")) == on);
                if shown == on && known { return }
                assert!(Instant::now() < until, "Plan mode is not {on}:\n{}", account.terminal.screen());
                if shown != on { keys(&["BTab"]); }
                device.pump(Duration::from_millis(500));
            }
        };
        // Ultra holds in Plan mode too, and is left there too: the only effort that does.
        let choose = |device: &mut Device, effort: &str| {
            let params = api::ChatModelParams { chat: device.chat.unwrap(), model: "gpt-5.6-sol".into(), effort: Some(effort.into()) };
            let call = device.ask(commands::ChatModel::PART, commands::ChatModel::ID, params.encoded());
            let answer = device.answer(call, Duration::from_secs(30));
            assert!(matches!(&answer, Some(Outcome::Ok(bytes)) if api::ChatSent::decode(bytes).is_some_and(|s| s.written)), "{effort}: {answer:?}\n{}", account.terminal.screen());
        };
        for (effort, sent) in [("ultra", "max"), ("high", "high")] {
            choose(&mut device, effort);
            plan(&mut device, true);
            let told = send(&mut device, &format!("settings-{effort}-plan"));
            assert!(told.starts_with(&format!("gpt-5.6-sol {sent} ")), "{effort} in Plan mode: {told}");
            plan(&mut device, false);
        }
        // In Plan mode Codex asks whether an effort is for that mode only. The user is asked, not passed over.
        plan(&mut device, true);
        let params = api::ChatModelParams { chat: device.chat.unwrap(), model: "gpt-5.6-sol".into(), effort: Some("low".into()) };
        let call = device.ask(commands::ChatModel::PART, commands::ChatModel::ID, params.encoded());
        shows("Apply reasoning change");
        assert!(device.answer(call, Duration::from_secs(1)).is_none(), "the choice is the user's");
        keys(&["Escape"]);
    }
    let saved = std::fs::read_to_string(account.root.join(".codex/config.toml")).unwrap_or_default();
    println!("SAVED {:?}", saved.lines().filter(|l| l.starts_with("model")).collect::<Vec<_>>());
    device.end(false);
}

/// Stop ends the turn that runs and nothing else: an idle Codex, stopped twice over, is still there (typed, two Ctrl-C
/// quit it).
#[test] #[ignore = "real Codex: test/chat-torture.py"]
fn codex_stops_its_turn_and_stays() {
    let account = Account::new("codex");
    let mut device = Device::start(&account.root);
    assert!(device.open(Duration::from_secs(90)), "{}", account.terminal.screen());
    let send = |device: &mut Device, text: &str| {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let call = device.send(text.into(), api::ChatMode::PROMPT);
            let answer = device.answer(call, Duration::from_secs(40));
            if matches!(&answer, Some(Outcome::Ok(bytes)) if api::ChatSent::decode(bytes).is_some_and(|s| s.written)) { return }
            assert!(Instant::now() < until, "{answer:?}\n{}", account.terminal.screen());
            device.pump(Duration::from_millis(500));
        }
    };
    let stop = |device: &mut Device| {
        let params = api::ChatRef { chat: device.chat.unwrap() };
        let call = device.ask(commands::ChatStop::PART, commands::ChatStop::ID, params.encoded());
        let answer = device.answer(call, Duration::from_secs(40));
        assert!(matches!(&answer, Some(Outcome::Ok(bytes)) if api::ChatSent::decode(bytes).is_some_and(|s| s.written)), "{answer:?}");
    };
    let busy = |device: &mut Device, wanted: bool| {
        let until = Instant::now() + Duration::from_secs(30);
        while device.value.as_ref().is_none_or(|v| v.busy != wanted) {
            assert!(Instant::now() < until, "busy is not {wanted}\n{}", account.terminal.screen());
            device.pump(Duration::from_millis(20));
        }
    };
    // The model holds this turn until it is let go, which it never is.
    send(&mut device, "FIXTURE_BARRIER_0123456789abcdef0123456789abcdef hold on");
    busy(&mut device, true);
    stop(&mut device);
    busy(&mut device, false);
    stop(&mut device);
    stop(&mut device);
    send(&mut device, "still here");
    let until = Instant::now() + Duration::from_secs(20);
    while !account.terminal.screen().contains("fixture reply: still here") {
        assert!(Instant::now() < until, "Codex is gone:\n{}", account.terminal.screen());
        device.pump(Duration::from_millis(50));
    }
    device.end(false);
}

/// Codex holds its own queue and goes on through it with no helper left, in order, each once.
#[test] #[ignore = "real Codex: test/chat-torture.py"]
fn codex_sends_its_queue_with_nobody_connected() {
    const HELD: &str = "0123456789abcdef0123456789abcdef";
    let account = Account::new("codex");
    let mut device = Device::start(&account.root);
    assert!(device.open(Duration::from_secs(90)), "{}", account.terminal.screen());
    let call = device.send(format!("FIXTURE_BARRIER_{HELD} hold on"), api::ChatMode::PROMPT);
    let answer = device.answer(call, Duration::from_secs(40));
    assert!(matches!(&answer, Some(Outcome::Ok(bytes)) if api::ChatSent::decode(bytes).is_some_and(|s| s.written)), "{answer:?}");
    let until = Instant::now() + Duration::from_secs(30);
    while !account.state.join("barriers").join(HELD).join("accepted.json").exists() {
        assert!(Instant::now() < until, "the turn did not start\n{}", account.terminal.screen());
        device.pump(Duration::from_millis(50));
    }
    for number in [1, 2] {
        let call = device.queue(format!("torture-{number}-end"));
        let answer = device.answer(call, Duration::from_secs(40));
        assert!(matches!(answer, Some(Outcome::Ok(_))), "{answer:?}");
    }
    device.end(false);
    assert_eq!(account.truth().0, Vec::<usize>::new(), "Codex still works");
    std::fs::write(account.state.join("barriers").join(HELD).join("release"), b"").unwrap();
    let until = Instant::now() + Duration::from_secs(40);
    while account.truth().0.len() < 2 {
        assert!(Instant::now() < until, "the queue stayed: {:?}\n{}", account.truth(), account.terminal.screen());
        io::wait(&[], Some(200));
    }
    io::wait(&[], Some(1500));
    assert_eq!(account.truth(), (vec![1, 2], String::new()));
}

/// A Pi that registers only after it was looked at, and prints nothing since, is found all the same.
#[test] #[ignore = "real Pi: test/chat-torture.py"]
fn pi_is_found_once_it_registers() {
    let account = Account::new("pi");
    let sessions = account.state.join("pi-home/dispatch/sessions");
    let until = Instant::now() + Duration::from_secs(60);
    let registration = loop {
        let found = std::fs::read_dir(&sessions).into_iter().flatten().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "json"));
        if let Some(found) = found { break found }
        assert!(Instant::now() < until, "Pi did not register:\n{}", account.terminal.screen());
        std::thread::sleep(Duration::from_millis(20));
    };
    // Its first screen is drawn: from now on it is quiet.
    std::thread::sleep(Duration::from_secs(2));
    let aside = registration.with_extension("aside");
    std::fs::rename(&registration, &aside).unwrap();
    let mut device = Device::start(&account.root);
    assert!(device.open(Duration::from_secs(30)), "{}", account.terminal.screen());
    assert!(device.value.as_ref().unwrap().setup.is_some(), "without its registration Chat cannot talk to it");
    device.pump(Duration::from_secs(1));
    std::fs::rename(&aside, &registration).unwrap();
    let until = Instant::now() + Duration::from_secs(12);
    while device.value.as_ref().is_none_or(|v| v.setup.is_some()) {
        assert!(Instant::now() < until, "Pi registered and its chat never came");
        // Its chat is another one now: the pane's.
        device.pump(Duration::from_millis(100));
        if device.value.is_none() { assert!(device.open(Duration::from_secs(12)), "its chat did not open"); }
    }
    device.end(false);
}
