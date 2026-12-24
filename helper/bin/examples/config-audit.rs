//! Live custom-config audit through the current helper. The Python runner owns the private tmux server.
use messages::api::{self, Call, Envelope, EnvelopeCall, Outcome, commands, notify};
use std::{collections::BTreeMap, io::{Read, Write}, os::fd::AsRawFd, process::{Child, ChildStdin, ChildStdout, Command, Stdio}, time::{Duration, Instant}};

struct Audit {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
    buffer: Vec<u8>,
    backends: Option<api::MuxBackends>,
    trees: BTreeMap<u32, api::MuxTree>,
    results: BTreeMap<u64, Outcome>,
    next: u64,
}

impl Audit {
    fn new() -> Self {
        let binary = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("dispatch-helper");
        let mut child = Command::new(binary).arg("local").env("SHELL", "/bin/sh")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let mut audit = Self { child, input, output, buffer: Vec::new(), backends: None, trees: BTreeMap::new(), results: BTreeMap::new(), next: 1 };
        audit.call::<commands::MuxOpen>(api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }).unwrap();
        audit.until(|a| a.backends.as_ref().is_some_and(|b| b.backends.iter().any(|b| b.default)));
        let backend = audit.backends.as_ref().unwrap().backends.iter().find(|b| b.default).unwrap().id;
        audit.call::<commands::MuxClaim>(api::MuxClaimParams { kind: api::MuxKind::TMUX, enabled: true, close_launching: false }).unwrap();
        audit.call::<commands::MuxOpen>(api::MuxOpenParams { features: None, object: 2, key: api::MuxKey::Backend(api::MuxKeyBackend { id: backend }) }).unwrap();
        audit.until(|a| a.trees.get(&2).is_some_and(|t| !t.sessions.is_empty()));
        audit
    }

    fn until(&mut self, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(start.elapsed() < Duration::from_secs(5), "audit operation exceeded five seconds");
            if !dispatch_helper::io::wait(&[(self.output.as_raw_fd(), false)], Some(100))[0].0 { continue; }
            let mut bytes = [0; 65536];
            let count = self.output.read(&mut bytes).unwrap();
            assert!(count > 0, "the audit helper ended");
            self.buffer.extend_from_slice(&bytes[..count]);
            for envelope in dispatch_helper::surface::envelopes(&mut self.buffer).unwrap() {
                match envelope {
                    Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data) {
                        Some(api::Notify::Mux(notify::Mux::Backends(v))) => self.backends = Some(v.backends),
                        Some(api::Notify::Mux(notify::Mux::Tree(v))) => { self.trees.insert(v.object, v.tree); },
                        _ => {},
                    },
                    Envelope::Result(r) => { self.results.insert(r.call, r.outcome); },
                    _ => {},
                }
            }
        }
    }

    fn call<C: Call>(&mut self, params: C::Params) -> Result<C::Result, String> {
        let call = self.next;
        self.next += 1;
        let request = C::command(params);
        let (part, command) = request.id();
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Call(EnvelopeCall { route: 0, call, part, command, params: request.encoded() }).write(out));
        self.input.write_all(&bytes).unwrap();
        self.until(|a| a.results.contains_key(&call));
        match self.results.remove(&call).unwrap() {
            Outcome::Ok(bytes) => C::read_result(&bytes).ok_or_else(|| "malformed audit reply".into()),
            other => Err(format!("{other:?}")),
        }
    }

    /// The replaced helper opened an entire server. The current owner admits its PTY control clients: attach each
    /// native session under test, so every table is still queried through the real owner of that session.
    fn open(&mut self, tmux: &str, socket: &str, session: &str, object: u32) -> u16 {
        let parent = self.trees[&2].sessions[0].id;
        // MuxCreate takes the program command. macOS's native owner supplies `exec -l` itself.
        let text = format!("{} -S {} -CC attach-session -t {}", quote(tmux), quote(socket), quote(session));
        let created = self.call::<commands::MuxCreate>(api::MuxCreateParams { parent, command: Some(text), ..Default::default() }).unwrap();
        let client = |a: &Self| a.trees.get(&2)?.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes)
            .find(|p| p.id == created.pane)?.client.as_ref().map(|c| c.backend);
        self.until(|a| client(a).is_some());
        let backend = client(self).unwrap();
        self.call::<commands::MuxOpen>(api::MuxOpenParams { features: None, object, key: api::MuxKey::Backend(api::MuxKeyBackend { id: backend }) }).unwrap();
        self.until(|a| a.trees.get(&object).is_some_and(|t| t.sessions.iter().any(|s| !s.windows.is_empty())));
        backend
    }

    fn terminals(&self, object: u32) -> Vec<(u16, String)> {
        self.trees[&object].sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes)
            .map(|p| (p.id, p.target.clone().expect("the tmux pane's native key"))).collect()
    }
}

impl Drop for Audit {
    fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); }
}

fn quote(value: &str) -> String { format!("'{}'", value.replace('\'', "'\\''")) }

fn json(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""), '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)), c => out.push(c),
        }
    }
    out + "\""
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let mut audit = Audit::new();
    let backend = audit.open(&args[1], &args[2], "audit", 3);
    println!("OPEN=OK");
    let terminal = audit.terminals(3)[0].0;
    match args[3].as_str() {
        "prefix" => {
            let sessions = Command::new(&args[1]).args(["-S", &args[2], "list-sessions", "-F", "#{session_name}"]).output().unwrap();
            assert!(sessions.status.success(), "{}", String::from_utf8_lossy(&sessions.stderr));
            let mut terminals = audit.terminals(3);
            for (index, session) in String::from_utf8(sessions.stdout).unwrap().lines().filter(|s| *s != "audit").enumerate() {
                let object = 4 + index as u32;
                audit.open(&args[1], &args[2], session, object);
                terminals.extend(audit.terminals(object));
            }
            for (index, (node, key)) in terminals.into_iter().enumerate() {
                match audit.call::<commands::MuxPrefix>(api::MuxPrefixParams { node }) {
                    Ok(prefix) => {
                        println!("PREFIX_KEY={:?} REPEAT={:?} PREFIX2={:?} TERMINAL=tmux:{key}", prefix.key, prefix.repeat_ms, prefix.prefix2);
                        if index > 0 { continue; }
                        for binding in prefix.bindings.into_iter().filter(|b| ["c", "h", "X"].contains(&b.key.as_str()) || b.key.contains('%')) {
                            println!("BINDING={binding:?}");
                        }
                    },
                    Err(error) => println!("PREFIX=ERR {error:?}"),
                }
            }
        },
        "create" | "split" | "create-command" | "create-shell" => {
            let parent = if args[3] == "split" { terminal } else { backend };
            let command = (args[3] == "create-command").then(|| "/bin/sh -c 'exec /bin/cat'".into());
            println!("CREATE={:?}", audit.call::<commands::MuxCreate>(api::MuxCreateParams { parent, command, ..Default::default() }));
            println!("FOCUS={:?}", audit.call::<commands::MuxFocus>(api::MuxFocusParams { pane: Some(terminal) }));
        },
        "prefix-json" => {
            let prefix = audit.call::<commands::MuxPrefix>(api::MuxPrefixParams { node: terminal }).unwrap();
            let optional = |value: &Option<String>| value.as_deref().map_or("null".into(), json);
            let bindings: Vec<_> = prefix.bindings.iter().map(|b| format!("{{\"key\":{},\"command\":{},\"repeat\":{}}}", json(&b.key), json(&b.command), b.repeat)).collect();
            println!("{{\"key\":{},\"repeat_ms\":{},\"bindings\":[{}],\"prefix2\":{}}}", optional(&prefix.key), prefix.repeat_ms.map_or("null".into(), |ms| ms.to_string()), bindings.join(","), optional(&prefix.prefix2));
        },
        // 019 affinity names audit, through this session's real PTY owner.
        "names" => {
            let tmux = |extra: &[&str]| {
                let output = Command::new(&args[1]).args(["-S", &args[2]]).args(extra).env_remove("TMUX").output().unwrap();
                assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
                String::from_utf8_lossy(&output.stdout).trim().to_owned()
            };
            let own_id = audit.trees[&3].sessions[0].id;
            let own = |a: &Audit| a.trees[&3].sessions.iter().find(|s|s.id == own_id).map(|s|s.name.clone());
            println!("NAME_OPEN={:?}", own(&audit));
            tmux(&["rename-session", "-t", "audit", "renamed"]);
            audit.until(|a|own(a).as_deref() == Some("renamed"));
            println!("NAME_RENAMED={:?}", own(&audit));
            let window = tmux(&["new-window", "-d", "-t", "renamed:", "-P", "-F", "#{window_id}"]);
            let value = r#"{"version":1,"group":"0F0F0F0F-0000-4000-8000-000000000001","name":"extra","order":0,"usesDirectoryName":true}"#;
            tmux(&["set-option", "-w", "-t", &window, "@dispatch-window", value]);
            let extra = |a: &Audit|a.trees[&3].sessions.iter().find(|s|s.id != own_id).map(|s|s.name.clone());
            audit.until(|a|extra(a).is_some());
            println!("NAME_EXTRA={:?}", extra(&audit));
            tmux(&["rename-session", "-t", "renamed", "42"]);
            audit.until(|a|own(a).as_deref() != Some("renamed"));
            println!("NAME_NUMBERED={:?}", own(&audit));
        },
        "command" => println!("COMMAND={:?}", audit.call::<commands::MuxCommand>(api::MuxCommandParams { node: terminal, text: args[4].clone() })),
        _ => {},
    }
}
