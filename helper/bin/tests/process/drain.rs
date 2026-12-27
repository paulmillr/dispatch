//! Queued messages reach the agent without the app that sent them (drain.rs): real Claude Code in tmux against the
//! loopback fixture, the shipped helper, and the drainer it starts.
use super::*;
use super::attachments::{Client, requested, scene};

const HELD: &str = "0123456789abcdef0123456789abcdef";

/// A conversation whose agent works on a prompt the fixture holds until `release`, with a drainer allowed to start.
struct Busy { client: Client, chat: u32, _scene: Scene }

impl Busy {
    fn new() -> Self {
        let mut client = Client { app: App::configured(false, |_, command| { command.env("DISPATCH_QUEUE_DRAIN", "1"); }), serial: 0 };
        let scene = scene(&client, "claude");
        let chat = client.open();
        client.send(chat, &format!("FIXTURE_BARRIER_{HELD} work on this"), Vec::new()).unwrap();
        requested(&client, "work on this", "the turn did not start");
        client.app.take(|e| matches!(e, Envelope::Notify(n) if matches!(Notify::read(n.part, n.notify, &n.data),
            Some(Notify::Chat(notify::Chat::Listing(v))) if v.object == 2 && v.listing.as_ref().is_some_and(|v| v.value.busy && v.value.conversation.is_some()))));
        Self { client, chat, _scene: scene }
    }
    fn queue(&mut self, text: &str) -> api::ChatQueued {
        self.client.call::<commands::ChatQueueAdd>(api::ChatQueueAddParams { chat: self.chat, text: text.into(), mode: api::ChatMode::PROMPT, command: false, attachments: Vec::new() }.encoded())
    }
    fn release(&self) { std::fs::write(self.client.app.root.join("state/barriers").join(HELD).join("release"), b"").unwrap(); }
    fn requests(&self) -> String { std::fs::read_to_string(self.client.app.root.join("state/requests.jsonl")).unwrap_or_default() }
    /// How often the agent took `text` as a message, by its own transcript.
    fn asked(&self, text: &str) -> usize {
        fn transcripts(folder: &std::path::Path, found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) { transcripts(&entry.path(), found); }
                else if entry.path().extension().is_some_and(|e| e == "jsonl") && entry.path().components().any(|part| part.as_os_str() == "projects") { found.push(entry.path()); }
            }
        }
        let mut found = Vec::new();
        transcripts(&self.client.app.root, &mut found);
        assert!(!found.is_empty(), "no transcript");
        found.iter().flat_map(|path| std::fs::read_to_string(path).unwrap().lines().map(str::to_owned).collect::<Vec<_>>())
            .filter(|line| line.contains(text) && line.contains("\"type\":\"user\"") && !line.contains("tool_result")).count()
    }
    fn stored(&self) -> usize {
        std::fs::read_dir(self.client.app.root.join(".dispatch/state/queue")).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|e| e == "q")).count()
    }
    /// The drainer ended by itself, with nothing left to send.
    fn drained(&self) {
        let lock = self.client.app.root.join(".dispatch/state/queue/drain.lock");
        let start = Instant::now();
        while std::fs::File::open(&lock).is_ok_and(|file| file.try_lock().is_err()) {
            assert!(start.elapsed() < Duration::from_secs(60), "the drainer did not end");
            io::wait(&[], Some(200));
        }
        assert!(lock.exists(), "a drainer ran");
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        // A drainer still running ends with its lock's file.
        let _ = std::fs::remove_file(self.client.app.root.join(".dispatch/state/queue/drain.lock"));
    }
}

/// The connection ends while the agent works; the turn ends later, with nobody there: both messages go, in order, once.
#[test]
#[ignore = "needs real Claude Code and tmux against the existing localhost fixture"]
fn queued_messages_go_after_the_connection_ended() {
    let mut busy = Busy::new();
    busy.queue("first while away");
    busy.queue("second while away");
    busy.client.app.end();
    assert_eq!(busy.asked("first while away"), 0, "the agent still works");
    busy.release();
    requested(&busy.client, "first while away", "the first message");
    let requests = requested(&busy.client, "second while away", "the second message");
    assert!(requests.find("first while away") < requests.find("second while away"));
    busy.drained();
    assert_eq!((busy.asked("first while away"), busy.asked("second while away"), busy.stored()), (1, 1, 0), "{}", busy.requests());
}

/// So they do when the helper is killed, not ended.
#[test]
#[ignore = "needs real Claude Code and tmux against the existing localhost fixture"]
fn queued_messages_go_after_the_helper_was_killed() {
    let mut busy = Busy::new();
    busy.queue("sent after a crash");
    unsafe { kill(busy.client.app.child.id() as i32, 9); }
    busy.client.app.child.wait().unwrap();
    busy.release();
    requested(&busy.client, "sent after a crash", "the message");
    busy.drained();
    assert_eq!((busy.asked("sent after a crash"), busy.stored()), (1, 0));
}

/// An app that stays connected but left the chat (a phone's thread closed) has it sent too, once.
#[test]
#[ignore = "needs real Claude Code and tmux against the existing localhost fixture"]
fn queued_messages_go_while_the_chat_is_not_open() {
    let mut busy = Busy::new();
    busy.queue("sent with the chat closed");
    for object in [2, 3] { busy.client.call::<commands::ChatClose>(api::ChatCloseParams { object }.encoded()); }
    busy.release();
    requested(&busy.client, "sent with the chat closed", "the message");
    busy.drained();
    assert_eq!((busy.asked("sent with the chat closed"), busy.stored()), (1, 0));
    busy.client.app.end();
}

/// Stop holds the queue back, also from the drainer.
#[test]
#[ignore = "needs real Claude Code and tmux against the existing localhost fixture"]
fn a_stopped_queue_waits_for_the_user() {
    let mut busy = Busy::new();
    busy.queue("not after stop");
    busy.client.call::<commands::ChatStop>(api::ChatRef { chat: busy.chat }.encoded());
    busy.client.app.end();
    busy.drained();
    assert_eq!((busy.asked("not after stop"), busy.stored()), (0, 1), "{}", busy.requests());
}
