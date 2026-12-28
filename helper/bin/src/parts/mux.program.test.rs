use super::*;
use std::path::PathBuf;

/// Native terminals carry their verified chat without a bound tmux controller, as upstream's native discovery did.
/// Ambiguous or failed owners must also leave the topology, rather than retaining the last chat shown there.
#[test]
fn native_panes_publish_only_their_unique_live_chat_binding() {
    let helper = Helper::fixture(false);
    let owner = helper.native();
    let (backend, pane) = {
        let mut native = owner.borrow_mut();
        assert!(!native.tmux.bound());
        let backend = native.backend;
        let mux::Body::Backend(value) = &native.model.node(backend).unwrap().body else { unreachable!() };
        let session = value.sessions[0];
        let pane = native.model.create("native/chat-pane", mux::Body::Pane(mux::Pane::default()));
        let window = native.model.create("native/chat-window", mux::Body::Window(mux::Window {
            active: Some(pane),
            layout: Some(mux::Layout { x: 0, y: 0, cols: 80, rows: 24, cell: mux::Cell::Pane(pane) }),
            ..Default::default()
        }));
        native.model.edit(session, |value: &mut mux::Session| value.windows.push(window));
        native.model.commit();
        (backend, pane)
    };
    let bind = |chat| {
        helper.chat().borrow_mut().receive(crate::chat::Event::Bound {
            binding: crate::chat::Binding { chat, terminal: pane, process: api::SshProcess { pid: chat, ..Default::default() },
                                           session: None, transcript: None, directory: "/".into() },
            value: api::ChatValue { key: "claude".into(), ..Default::default() },
        });
    };
    bind(7);
    assert_eq!(helper.chat().borrow().bindings(&owner.borrow()).get(&pane), Some(&(7, "claude".into())));
    let client = Client::new(&helper);
    let mut mux = Mux::new(helper.clone(), Default::default(), client).unwrap();
    mux.call(1, commands::MuxOpen::ID, &api::MuxOpenParams {
        object: 9, key: MuxKey::Backend(api::MuxKeyBackend { id: backend }), ..Default::default()
    }.encoded(), 0, &mut Out::default());
    let published = |mux: &mut Mux| {
        mux.values(0, &mut Out::default());
        let Some(Value::Tree(tree)) = &mux.states[&9].value else { panic!("a native tree is published") };
        tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find(|p| p.id == pane).unwrap().clone()
    };
    let value = published(&mut mux);
    assert_eq!(value.chat, Some(7), "a native pane does not need a bound tmux controller");
    assert_eq!(value.agent.as_ref().map(|agent| agent.app.as_str()), Some("claude"));
    bind(8);
    let value = published(&mut mux);
    assert_eq!((value.chat, value.agent), (None, None), "ambiguous owners name neither");
    helper.chat().borrow_mut().receive(crate::chat::Event::Failed { chat: 8, reason: "ended".into() });
    assert_eq!(published(&mut mux).chat, Some(7));
    helper.chat().borrow_mut().receive(crate::chat::Event::Failed { chat: 7, reason: "ended".into() });
    let value = published(&mut mux);
    assert_eq!((value.chat, value.agent), (None, None), "failed owners leave the pane");
}

struct Run {
    mux: Option<Mux>,
    root: PathBuf,
    out: Out,
    backends: Option<api::MuxBackends>,
    tree: Option<api::MuxTree>,
    results: BTreeMap<u64, Outcome>,
    call: u64,
    now: u64,
    /// A pty part on the same helper (`views`), its output and when (ms) it sent each pane state.
    pty: Option<(crate::parts::pty::Pty, Out, Vec<u64>)>,
}

impl Drop for Run {
    fn drop(&mut self) {
        // Link::drop ends the in-process helper and reaps its own PTY children, also on an assertion failure.
        drop(self.mux.take());
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

impl Run {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("dispatch-mux-program-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let helper = Helper::fixture(false);
        let client = Client::new(&helper);
        let mut run = Self { mux: Some(Mux::new(helper, Default::default(), client).unwrap()), root, out: Out::default(), backends: None, tree: None, results: BTreeMap::new(), call: 0, now: 0, pty: None };
        run.call(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 1, key: MuxKey::Backends }.encoded());
        run.until(|r| r.backends.as_ref().is_some_and(|b| !b.backends.is_empty()));
        let id = run.backends.as_ref().unwrap().backends[0].id;
        run.call(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 2, key: MuxKey::Backend(api::MuxKeyBackend { id }) }.encoded());
        run.until(|r| r.tree.as_ref().is_some_and(|t| !t.sessions.is_empty()));
        run.create(None);
        run
    }

    #[track_caller]
    fn until(&mut self, done: impl Fn(&Self) -> bool) {
        // In real time: a pass waits at most 10 ms, and on a busy machine the shells it waits for take longer than any count.
        let started = std::time::Instant::now();
        while started.elapsed() < std::time::Duration::from_secs(60) {
            for e in self.out.envelopes.drain(..) {
                match e {
                    Envelope::Result(r) => { self.results.insert(r.call, r.outcome); }
                    Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data) {
                        Some(api::Notify::Mux(notify::Mux::Backends(v))) => self.backends = Some(v.backends),
                        Some(api::Notify::Mux(notify::Mux::Tree(v))) => self.tree = Some(v.tree),
                        other => panic!("{other:?}"),
                    },
                    other => panic!("{other:?}"),
                }
            }
            if done(self) { return; }
            let mux = self.mux.as_mut().unwrap();
            let pass = std::time::Instant::now();
            crate::io::wait_on(&mux.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(), Some(10));
            // Ten times real time, for what is paced; real time while an `ssh -G` runs, which has two seconds to answer.
            self.now += if mux.resolving.is_empty() { 100 } else { pass.elapsed().as_millis() as u64 };
            // A reactor pass: begin, then step (the shared native advances once per pass).
            mux.begin();
            mux.step(self.now, &[], &mut self.out).unwrap();
            if let Some((pty, out, states)) = &mut self.pty {
                pty.step(self.now, &[], out).unwrap();
                for e in out.envelopes.drain(..) {
                    if let Envelope::Notify(n) = e && let Some(api::Notify::Pty(notify::Pty::State(_))) = api::Notify::read(n.part, n.notify, &n.data) { states.push(self.now) }
                }
            }
        }
        panic!("the native helper did not produce the requested value");
    }

    fn call(&mut self, command: u16, params: Vec<u8>) -> Outcome {
        self.call += 1;
        let call = self.call;
        self.mux.as_mut().unwrap().call(call, command, &params, self.now, &mut self.out);
        self.until(|r| r.results.contains_key(&call));
        self.results.remove(&call).unwrap()
    }

    fn create(&mut self, command: Option<String>) -> api::MuxCreated {
        let parent = self.tree.as_ref().unwrap().sessions[0].id;
        // Every pane starts in the root (the old native's own directory), where its program writes.
        // The program itself gives us its PID, independently of the helper's tty inspection.
        let answer = self.call(commands::MuxCreate::ID, api::MuxCreateParams { parent, axis: None, directory: Some(self.root.as_os_str().as_encoded_bytes().to_vec()), command, wait: false, login: None, ..Default::default() }.encoded());
        let Outcome::Ok(bytes) = answer else { panic!("{answer:?}") };
        commands::MuxCreate::read_result(&bytes).unwrap()
    }

    fn pane(&self, id: u16) -> Option<api::MuxPane> {
        self.tree.as_ref()?.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find(|p| p.id == id).cloned()
    }

    fn dismiss(&mut self, node: u16, force: bool, check: bool) -> api::MuxDismissed {
        let answer = self.call(commands::MuxDismiss::ID, api::MuxDismissParams { node, force, check }.encoded());
        let Outcome::Ok(bytes) = answer else { panic!("a close request answers its disposition: {answer:?}") };
        commands::MuxDismiss::read_result(&bytes).unwrap()
    }
}

/// A pane's own commands (show, read, process, disconnect) on a pane that ended answer gone, as every command naming an
/// ended node does (mux.expired.test.rs); none of them acts on what is left of it.
#[test]
fn a_pane_command_on_an_ended_pane_answers_gone() {
    if isolation::isolated() { return; }
    let mut r = Run::new("ended");
    let created = r.create(None);
    r.until(|r| r.pane(created.pane).is_some());
    assert_eq!(r.call(commands::MuxKill::ID, api::MuxKillParams { node: created.pane }.encoded()), Outcome::Ok(Vec::new()));
    r.until(|r| r.pane(created.pane).is_none());
    let shown = r.tree.clone();
    let calls = [
        (commands::MuxShow::ID, api::MuxShowParams { pane: created.pane, shown: true, at: 9 }.encoded()),
        (commands::MuxRead::ID, api::MuxReadParams { pane: created.pane }.encoded()),
        (commands::MuxProcess::ID, api::MuxProcessParams { pane: created.pane }.encoded()),
        (commands::MuxDisconnect::ID, api::MuxDisconnectParams { pane: created.pane, process: Default::default() }.encoded()),
    ];
    let results = calls.into_iter().map(|(command, params)| r.call(command, params)).collect::<Vec<_>>();
    assert_eq!((results, r.tree.clone()), (vec![Outcome::Gone; 4], shown));
}

/// `text` as a pane's command: a Mac runs a command as one program (`exec -l <command>`, native.rs `prepare`), so a
/// script goes through `/bin/sh -c`.
fn script(text: &str) -> String { format!("/bin/sh -c '{}'", text.replace('\'', "'\\''")) }

/// The tree without what the helper samples live (each pane's foreground and busy state: their own tests).
fn stable(tree: &api::MuxTree) -> api::MuxTree {
    let mut tree = tree.clone();
    for pane in tree.sessions.iter_mut().flat_map(|s| &mut s.windows).flat_map(|w| &mut w.panes) { pane.foreground.clear(); pane.busy = None; }
    tree
}
fn edited(tree: &api::MuxTree, pane: u16, edit: impl Fn(&mut api::MuxPane)) -> api::MuxTree {
    let mut tree = tree.clone();
    tree.sessions.iter_mut().flat_map(|s| &mut s.windows).flat_map(|w| &mut w.panes).filter(|p| p.id == pane).for_each(edit);
    tree
}

/// The part over the helper's own native terminals: a pane created in the native tree (the result names the new
/// nodes: the tree is the one before plus them), its launcher's SSH shown on it while the ssh part has one, its bell
/// set when it rings and cleared by the app's visit after it, focused and not, renamed by the id the tree gives it
/// (its window takes the name), sized (the pane, then its window: the pane fills it, placed at that size), killed (the
/// tree is the one before it was created); then every command naming what ended is gone and changes nothing. A
/// full-path SSH (not our wrapper) is described by its own foreground identity and its `ssh -G`, and clears when that
/// SSH ends while its pane lives on.
#[test]
fn actions_change_the_tree_they_name() {
    if isolation::isolated() { return; }
    let mut r = Run::new("actions");
    let before = stable(r.tree.as_ref().unwrap());
    let session = before.sessions[0].id;
    let created = r.create(Some(script("while :; do if [ -e bell ]; then printf '\\a'; rm bell; fi; sleep 0.05; done")));
    r.until(|r| r.pane(created.pane).is_some());
    let after = stable(r.tree.as_ref().unwrap());
    let mut without = after.clone();
    without.sessions[0].windows.retain(|w| w.id != created.node);
    without.sessions[0].active = before.sessions[0].active;
    assert_eq!((without.sessions, after.sessions[0].windows.iter().find(|w| w.id == created.node).map(|w| w.panes.iter().map(|p| p.id).collect::<Vec<_>>())),
        (before.sessions.clone(), Some(vec![created.pane])), "the tree before, plus the new window (its pane) in the session");
    // The ssh part's launcher on the pane's tty: shown with its route while it is there.
    r.until(|r| r.mux.as_ref().unwrap().terminals.contains_key(&created.pane));
    let tty = r.mux.as_ref().unwrap().terminals[&created.pane];
    let destination = api::SshDestination { executable: "/usr/bin/ssh".into(), destination: "host".into(), options: Vec::new(), account: None, configuration_fingerprint: None };
    r.mux.as_ref().unwrap().links.borrow_mut().origins.insert(tty, crate::ssh::Origin { route: Some(1), destination: destination.clone(), hidden: false, owner: None });
    let routed = edited(&after, created.pane, |p| p.ssh = Some(api::MuxSsh { destination: destination.clone(), route: Some(1), process: None }));
    r.until(|r| stable(r.tree.as_ref().unwrap()) == routed);
    r.mux.as_ref().unwrap().links.borrow_mut().origins.clear();
    r.until(|r| stable(r.tree.as_ref().unwrap()) == after);
    // A bell is set when it happens and cleared by the app's visit after it (spec "Mosh": "set when it happens, cleared by a visit
    // to the tab"), whether or not the pane was shown when it rang.
    for _ in 0..2 {
        // The program rings once it sees the file, then removes it: the next file is written only after that.
        std::fs::write(r.root.join("bell"), "").unwrap();
        r.until(|r| !r.root.join("bell").exists() && r.pane(created.pane).is_some_and(|p| p.alerts.bell));
        assert_eq!(r.call(commands::MuxShow::ID, api::MuxShowParams { pane: created.pane, shown: true, at: r.now }.encoded()), Outcome::Ok(Vec::new()));
        r.until(|r| stable(r.tree.as_ref().unwrap()) == after);
    }
    // Focused, then none focused.
    assert_eq!(r.call(commands::MuxFocus::ID, api::MuxFocusParams { pane: Some(created.pane) }.encoded()), Outcome::Ok(Vec::new()));
    r.until(|r| r.tree.as_ref().unwrap().focus == Some(created.pane));
    assert_eq!(r.call(commands::MuxFocus::ID, api::MuxFocusParams { pane: None }.encoded()), Outcome::Ok(Vec::new()));
    r.until(|r| r.tree.as_ref().unwrap().focus.is_none());
    let after = stable(r.tree.as_ref().unwrap());
    // Renamed: the pane's window takes the name, the pane keeps the program's title (4466c422c: one naming path, as
    // upstream's native mux); an empty name gives the window the program's name back.
    let renamed = |name: &str, renamed: bool| { let mut tree = after.clone(); tree.sessions.iter_mut().flat_map(|s| &mut s.windows).filter(|w| w.id == created.node).for_each(|w| (w.name, w.renamed) = (name.into(), renamed)); tree };
    let program = after.sessions.iter().flat_map(|s| &s.windows).find(|w| w.id == created.node).unwrap().name.clone();
    assert_eq!(r.call(commands::MuxRename::ID, api::MuxRenameParams { node: created.pane, name: "named".into() }.encoded()), Outcome::Ok(Vec::new()));
    r.until(|r| stable(r.tree.as_ref().unwrap()) == renamed("named", true));
    assert_eq!(r.call(commands::MuxRename::ID, api::MuxRenameParams { node: created.pane, name: String::new() }.encoded()), Outcome::Ok(Vec::new()));
    r.until(|r| stable(r.tree.as_ref().unwrap()) == renamed(&program, false));
    // Sized: the pane, then its window (the pane fills it), each placed at that size.
    let at = |r: &Run, size: (u16, u16)| r.tree.as_ref().is_some_and(|t| {
        let window = t.sessions.iter().flat_map(|s| &s.windows).find(|w| w.id == created.node);
        let pane = window.and_then(|w| w.panes.iter().find(|p| p.id == created.pane));
        pane.is_some_and(|p| (p.cols, p.rows) == size) && window.and_then(|w| w.layout.as_ref()).is_some_and(|l| (l.cols, l.rows) == size)
    });
    assert_eq!(r.call(commands::MuxResize::ID, api::MuxResizeParams { node: created.pane, cols: 100, rows: 30 }.encoded()), Outcome::Ok(Vec::new()));
    r.until(|r| at(r, (100, 30)));
    assert_eq!(r.call(commands::MuxResize::ID, api::MuxResizeParams { node: created.node, cols: 90, rows: 20 }.encoded()), Outcome::Ok(Vec::new()));
    r.until(|r| at(r, (90, 20)));
    // Killed: the tree is the one before it was created.
    assert_eq!(r.call(commands::MuxKill::ID, api::MuxKillParams { node: created.pane }.encoded()), Outcome::Ok(Vec::new()));
    r.until(|r| !r.tree.as_ref().unwrap().sessions.iter().flat_map(|s| &s.windows).any(|w| w.id == created.node));
    let mut back = stable(r.tree.as_ref().unwrap());
    back.sessions[0].active = before.sessions[0].active;
    assert_eq!(back.sessions, before.sessions);
    // Every command naming what ended (the pane, its window) is gone: nothing done, the tree as it was.
    let shown = stable(r.tree.as_ref().unwrap());
    let ended = [
        (commands::MuxCreate::ID, api::MuxCreateParams { parent: created.pane, ..Default::default() }.encoded()),
        (commands::MuxDetach::ID, api::MuxDetachParams { node: created.pane, detached: true }.encoded()),
        (commands::MuxDismiss::ID, api::MuxDismissParams { node: created.pane, force: false, check: false }.encoded()),
        (commands::MuxFocus::ID, api::MuxFocusParams { pane: Some(created.pane) }.encoded()),
        (commands::MuxKill::ID, api::MuxKillParams { node: created.pane }.encoded()),
        (commands::MuxMove::ID, api::MuxMoveParams { node: created.node, parent: session, before: None, name: None }.encoded()),
        (commands::MuxRename::ID, api::MuxRenameParams { node: created.pane, name: "named".into() }.encoded()),
        (commands::MuxResize::ID, api::MuxResizeParams { node: created.pane, cols: 80, rows: 24 }.encoded()),
        (commands::MuxResizeSplit::ID, api::MuxResizeSplitParams { window: created.node, divider: 0, ratio: 0.5 }.encoded()),
        (commands::MuxShow::ID, api::MuxShowParams { pane: created.pane, shown: true, at: 9 }.encoded()),
        (commands::MuxZoom::ID, api::MuxZoomParams { window: created.node, pane: None }.encoded()),
    ];
    let results = ended.into_iter().map(|(command, params)| r.call(command, params)).collect::<Vec<_>>();
    assert_eq!((results, stable(r.tree.as_ref().unwrap())), (vec![Outcome::Gone; 11], shown));
    // Full-path SSH bypasses our wrapper. Its own foreground identity and ssh -G describe the destination; the pane
    // stays alive when that SSH ends, so clearing must not depend on deleting its topology. SSH says something (-v), as
    // one that connects does: a pane first looked at before its shell started SSH is looked at again for what it prints.
    let created = r.create(Some(script("/usr/bin/ssh -v -tt -F /dev/null -oProxyCommand='sleep 60' -oHostName=server -l user alias; exec sleep 60")));
    let scope = |r: &Run| r.pane(created.pane).and_then(|p| p.ssh);
    r.until(|r| scope(r).is_some_and(|ssh| ssh.destination.configuration_fingerprint.is_some()));
    let observed = stable(r.tree.as_ref().unwrap());
    let process = r.mux.as_ref().unwrap().scopes[&created.pane].0.clone();
    // The oracle: the arguments as the shell gave them, and ssh's own -G of them.
    let arguments = ["/usr/bin/ssh", "-v", "-tt", "-F", "/dev/null", "-oProxyCommand=sleep 60", "-oHostName=server", "-l", "user", "alias"].map(String::from);
    assert_eq!(process.executable, arguments[0]);
    let stdout = std::process::Command::new(&arguments[0]).args(["-G", "-o", "ClearAllForwardings=no"]).args(&arguments[1..]).output().unwrap();
    assert!(stdout.status.success());
    let destination = crate::ssh::configuration(crate::ssh::invocation(&arguments[0], &arguments).unwrap(), &String::from_utf8(stdout.stdout).unwrap());
    let plain = edited(&observed, created.pane, |p| p.ssh = None);
    assert_eq!(observed, edited(&plain, created.pane, |p| p.ssh = Some(api::MuxSsh { destination: destination.clone(), route: None, process: Some(process.clone()) })));
    assert!(std::process::Command::new("/bin/kill").args(["-TERM", &process.pid.to_string()]).status().unwrap().success());
    r.until(|r| scope(r).is_none());
    assert_eq!(r.call(commands::MuxKill::ID, api::MuxKillParams { node: created.pane }.encoded()), Outcome::Ok(Vec::new()));
}

/// A client that shows no pane's `busy` (`busy.omitted`, the phone) gets trees without it, so no tree for its changes
/// alone; a close still checks.
#[test]
fn an_open_can_leave_out_what_a_pane_is_busy_with() {
    if isolation::isolated() { return; }
    let mut r = Run::new("unjudged");
    let shell = r.tree.as_ref().unwrap().sessions[0].windows[0].panes[0].id;
    r.until(|r| r.pane(shell).is_some_and(|p| p.busy == Some(false)));
    let id = r.backends.as_ref().unwrap().backends[0].id;
    r.call(commands::MuxClose::ID, api::MuxCloseParams { object: 2 }.encoded());
    r.tree = None;
    r.call(commands::MuxOpen::ID, api::MuxOpenParams { features: Some(vec!["busy.omitted".into()]), object: 3, key: MuxKey::Backend(api::MuxKeyBackend { id }) }.encoded());
    r.until(|r| r.pane(shell).is_some());
    let job = r.create(Some(script("exec sleep 60")));
    r.until(|r| r.pane(job.pane).is_some_and(|p| p.foreground.iter().any(|p| p.name == "sleep"))
        && r.mux.as_ref().unwrap().helper.native().borrow().panes[&job.pane].busy == Some(true));
    let before = r.mux.as_ref().unwrap().states[&3].version;
    r.mux.as_ref().unwrap().helper.native().borrow_mut().panes.get_mut(&job.pane).unwrap().busy = None;
    r.until(|r| r.mux.as_ref().unwrap().helper.native().borrow().panes[&job.pane].busy.is_none());
    let now = r.now;
    r.until(|r| r.now >= now + 1000);
    assert_eq!(r.mux.as_ref().unwrap().states[&3].version, before, "no tree for it");
    assert!([shell, job.pane].iter().all(|&pane| r.pane(pane).unwrap().busy.is_none()));
    assert_eq!(r.dismiss(job.pane, false, true), api::MuxDismissed { closed: false, confirmation: true, detached: false });
    assert!(r.dismiss(job.pane, true, false).closed);
}

#[test]
fn close_checks_preserve_work_and_prompt_never_kills_busy_work() {
    if isolation::isolated() { return; }
    let mut r = Run::new("close");
    let idle = r.tree.as_ref().unwrap().sessions[0].windows[0].panes[0].id;
    r.call(commands::MuxShow::ID, api::MuxShowParams { pane: idle, shown: true, at: r.now }.encoded());
    r.until(|r| r.pane(idle).is_some_and(|p| p.busy == Some(false)));
    assert_eq!(r.dismiss(idle, false, true), api::MuxDismissed { closed: false, confirmation: false, detached: false });
    let busy = r.create(Some(script("echo $$ > pid; exec sleep 60")));
    // The pid is written before the shell execs sleep: a close checked meanwhile inspects a process that changes.
    r.until(|r| r.pane(busy.pane).is_some_and(|p| p.foreground.iter().any(|p| p.name == "sleep")));
    assert_eq!(r.dismiss(busy.pane, false, true), api::MuxDismissed { closed: false, confirmation: true, detached: false });
    r.until(|r| r.pane(busy.pane).is_some_and(|p| p.busy == Some(true) && p.foreground.iter().any(|p| p.name == "sleep")));
    let before = r.tree.clone();
    assert_eq!(r.dismiss(busy.pane, false, false), api::MuxDismissed { closed: false, confirmation: true, detached: false });
    assert_eq!(r.tree, before, "a rejected close preserves the whole tree");
    assert_eq!(r.dismiss(busy.pane, true, false), api::MuxDismissed { closed: true, confirmation: false, detached: false });
    r.until(|r| r.pane(busy.pane).is_none());
    assert_eq!(r.dismiss(idle, false, false), api::MuxDismissed { closed: true, confirmation: false, detached: false });
}

/// A terminal is asked whether its shell is idle once: an unchanged screen, job and process ask nothing more, however many
/// samples pass, nor when another terminal prints (a helper asked every pane again each sample, about 80
/// inspections a second for 28 idle panes, each waking the reactor). Its own output asks again.
#[test]
fn an_unchanged_terminal_is_not_asked_whether_it_is_idle_again() {
    if isolation::isolated() { return; }
    let mut r = Run::new("idle-once");
    let first = r.tree.as_ref().unwrap().sessions[0].windows[0].panes[0].id;
    let second = r.create(None).pane;
    for pane in [first, second] { r.call(commands::MuxShow::ID, api::MuxShowParams { pane, shown: true, at: r.now }.encoded()); }
    r.until(|r| [first, second].iter().all(|&pane| r.pane(pane).is_some_and(|p| p.busy == Some(false))));
    let asked = |r: &Run| r.mux.as_ref().unwrap().helper.native().borrow().idle.as_ref().unwrap().asked();
    let wait = |r: &mut Run, ms: u64| { let until = r.now + ms; r.until(|r| r.now >= until) };
    let feed = |r: &Run, pane: u16| { let _ = r.mux.as_ref().unwrap().helper.native().borrow_mut().panes.get_mut(&pane).unwrap().term.feed(b"printed"); };
    let before = asked(&r);
    wait(&mut r, 3000);
    assert_eq!(asked(&r), before, "three seconds of samples of unchanged terminals ask nothing");
    feed(&r, second);
    wait(&mut r, 1000);
    assert_eq!(asked(&r), before + 1, "the terminal that printed is asked again, the other is not");
    feed(&r, first);
    wait(&mut r, 1000);
    assert_eq!(asked(&r), before + 2);
}

#[test]
fn pane_values_name_the_real_tty_foreground_and_its_busy_state() {
    if isolation::isolated() { return; }
    let mut r = Run::new("foreground");
    let created = r.create(Some(script("echo $$ > pid; exec sleep 60")));
    r.until(|r| std::fs::read_to_string(r.root.join("pid")).ok().and_then(|s| s.trim().parse::<u32>().ok()).is_some());
    let pid = std::fs::read_to_string(r.root.join("pid")).unwrap().trim().parse::<u32>().unwrap();
    let mut expected = r.pane(created.pane).unwrap();
    expected.foreground = vec![api::MuxProgram { pid, name: "sleep".into() }];
    expected.busy = Some(true);
    r.call(commands::MuxShow::ID, api::MuxShowParams { pane: created.pane, shown: true, at: r.now }.encoded());
    r.until(|r| r.pane(created.pane).is_some_and(|p| p.foreground == expected.foreground && p.busy == expected.busy));
    assert_eq!(r.pane(created.pane), Some(expected));
    assert_eq!(r.backends.as_ref().unwrap().backends[0].policy, api::MuxPolicy::PROMPT);
    r.dismiss(created.pane, true, false);
}

/// A pane the app hides gets its states a second apart; once `trigger` raises it (its program writes continuously, and
/// prints what a `bell` file holds when one appears in its directory: a bell, a clipboard copy), its newest state goes before the hidden rate's second and every
/// one after as a shown pane's for 2 s, then a second apart again (still
/// hidden). The raise is not a show: the pane's visit, alerts (besides what `changed` makes of them) and the focus stay.
fn follows(name: &str, trigger: impl FnOnce(&mut Run, u16), changed: impl Fn(Option<mux::Hint>) -> Option<mux::Hint>) {
    let mut r = Run::new(name);
    let pane = r.create(Some(script("while :; do echo $RANDOM; if [ -e bell ]; then cat bell; rm bell; fi; sleep 0.01; done"))).pane;
    let mux = r.mux.as_ref().unwrap();
    let mut pty = crate::parts::pty::Pty::new(mux.helper.clone(), mux.client.clone());
    let (mut out, helper) = (Out::default(), mux.helper.clone());
    pty.call(1, commands::PtyOpen::ID, &api::PtyOpenParams { object: 9, pane, grid: None, above: None }.encoded(), r.now, &mut out);
    r.pty = Some((pty, out, Vec::new()));
    r.call(commands::MuxShow::ID, api::MuxShowParams { pane, shown: false, at: r.now }.encoded());
    let sent = |r: &Run| r.pty.as_ref().unwrap().2.clone();
    let spaced = |times: &[u64]| times.windows(2).all(|w| w[1] >= w[0] + 1_000);
    // Hidden a while, then raised just after a state went.
    let hidden = r.now;
    r.until(|r| sent(r).iter().filter(|at| **at > hidden + 1_000).count() >= 3);
    let seen = |r: &Run| { let native = helper.native(); let native = native.borrow(); (native.model.hint(pane), native.focus) };
    let (hint, focus) = seen(&r);
    let raised = r.now;
    trigger(&mut r, pane);
    r.until(|r| r.now >= raised + 5_000);
    let times = sent(&r);
    let (paced, rest): (Vec<u64>, Vec<u64>) = times.iter().partition(|at| **at <= raised);
    assert!(spaced(&paced[1..]), "hidden: {paced:?}");
    let first = rest.first().copied().expect("a state after the raise");
    // At the hidden rate the next would go a second after the last.
    assert!(first < raised + 1_000, "the newest state goes at once: {raised} {rest:?}");
    let (window, after): (Vec<u64>, Vec<u64>) = rest.iter().partition(|at| **at < first + 2_000);
    // A second apart allows two in the window at most.
    assert!(window.len() > 2 && !spaced(&window), "raised: as a shown pane's {window:?}");
    assert!(!after.is_empty() && spaced(&[&window[window.len() - 1..], &after[..]].concat()), "a second apart again: {window:?} {after:?}");
    assert_eq!(seen(&r), (changed(hint), focus), "nothing else of the pane changed");
}

/// The app reads the hidden pane's screen (mux.read).
#[test]
fn a_hidden_pane_read_follows_for_a_while_and_stays_hidden() {
    if isolation::isolated() { return; }
    let read = |r: &mut Run, pane| assert_eq!(r.call(commands::MuxRead::ID, api::MuxReadParams { pane }.encoded()), Outcome::Ok(Vec::new()));
    follows("read", read, |hint| hint);
}

/// Someone types into the hidden pane (spec: one who interacted lately likely does again).
#[test]
fn a_hidden_pane_typed_into_follows_for_a_while_and_stays_hidden() {
    if isolation::isolated() { return; }
    let typed = |r: &mut Run, _| {
        let (pty, out, _) = r.pty.as_mut().unwrap();
        pty.call(2, commands::PtySend::ID, &api::PtySendParams { object: 9, bytes: b"x".to_vec() }.encoded(), r.now, out);
    };
    follows("typed", typed, |hint| hint);
}

/// The hidden pane's program rings (spec: a bell or notification raises its priority at once); its bell is its alert.
#[test]
fn a_hidden_pane_that_rings_follows_for_a_while_and_stays_hidden() {
    if isolation::isolated() { return; }
    let ring = |r: &mut Run, _| std::fs::write(r.root.join("bell"), b"\x07").unwrap();
    follows("bell", ring, |hint| hint.map(|h| mux::Hint { flags: h.flags | mux::BELL, ..h }));
}

/// The hidden pane's program writes the clipboard (spec "Mosh": a once-notification raises its priority at once,
/// as a bell does); a copy is no alert.
#[test]
fn a_hidden_pane_that_copies_follows_for_a_while_and_stays_hidden() {
    if isolation::isolated() { return; }
    let copy = |r: &mut Run, _| std::fs::write(r.root.join("bell"), b"\x1b]52;c;eA==\x07").unwrap();
    follows("copy", copy, |hint| hint);
}

/// A program that prints all the time (an agent's spinner) has its terminal's processes read at most once in
/// native::PACE while its foreground job is the same, not at every sample.
#[test]
fn output_alone_reads_a_terminals_processes_at_its_pace() {
    if isolation::isolated() { return; }
    let mut r = Run::new("pace");
    let created = r.create(Some(script("exec /usr/bin/python3 -uc \"import time\nwhile True: print(1, end=str()); time.sleep(.005)\"")));
    r.until(|r| r.pane(created.pane).is_some_and(|p| !p.foreground.is_empty()));
    let printed = |r: &Run| r.mux.as_ref().unwrap().helper.native().borrow().panes[&created.pane].term.version();
    let (from, first, before) = (r.now, printed(&r), crate::process::TABLES.with(|asked| asked.get()));
    r.until(|r| r.now >= from + 10_000);
    let asked = crate::process::TABLES.with(|asked| asked.get()) - before;
    assert!(printed(&r) > first + 20, "it printed all the while");
    // Two places read (the pane's own programs, the panes' terminals), each at its pace; a sample is every 350 ms.
    let paces = 10_000 / crate::native::PACE as usize;
    assert!((paces / 2..=2 * paces + 4).contains(&asked), "{asked} reads in 10 s");
}

/// What a launcher starts in its own foreground group is found once the pace ends, though its first output, right after a
/// read, was the last.
#[test]
fn a_launchers_quiet_child_is_found_when_the_pace_ends() {
    if isolation::isolated() { return; }
    let mut r = Run::new("launcher");
    let created = r.create(Some(script("until [ -e one ]; do :; done; printf one; until [ -e two ]; do :; done; /usr/bin/tail -f /dev/null & printf two; wait")));
    r.until(|r| r.pane(created.pane).is_some_and(|p| p.foreground.len() == 1));
    let native = r.mux.as_ref().unwrap().helper.native();
    let state = || { let native = native.borrow(); let pane = &native.panes[&created.pane]; (pane.term.version(), pane.sampled_at) };
    let found = |r: &Run| native.borrow().panes[&created.pane].programs.iter().any(|program| program.name == "tail") && r.now > 0;
    // Its first output is read (a pace after the last read at the latest): the clock stands there from now on.
    let (blank, read) = state();
    std::fs::write(r.root.join("one"), "").unwrap();
    r.until(|_| state().0 != blank && state().1 != read);
    let (first, read) = state();
    std::fs::write(r.root.join("two"), "").unwrap();
    let mut step = |r: &mut Run, now: u64| {
        std::thread::sleep(std::time::Duration::from_millis(5));
        let mux = r.mux.as_mut().unwrap();
        mux.begin();
        mux.step(now, &[], &mut r.out).unwrap();
    };
    for _ in 0..2000 { step(&mut r, read + 1); if state().0 != first { break } }
    assert_ne!(state().0, first, "the child's launcher printed");
    std::thread::sleep(std::time::Duration::from_millis(200)); // the child runs its program by then
    step(&mut r, read + 400);
    assert!(!found(&r), "a sample within the pace leaves it");
    step(&mut r, read + crate::native::PACE);
    assert!(found(&r), "the first sample after the pace finds it, with nothing more printed");
}

/// A pane whose check failed is checked again by itself three times, then only once something changed.
#[test]
fn a_refused_pane_is_checked_again_by_itself_for_a_while() {
    let (mut now, mut times, mut at) = (0, 0, Vec::new());
    loop {
        let refused = Refused::new(now, times, false, true);
        times = refused.times;
        let Some(wake) = refused.wake else { assert_eq!(refused.from, now + RECHECK); break };
        assert_eq!(refused.from, wake, "it may be checked once it is");
        at.push(wake); now = wake;
    }
    assert_eq!(at, [250, 1250, 6250]);
    let gone = Refused::new(70, 0, true, true);
    assert_eq!((gone.from, gone.wake), (70, Some(320)), "the shell of a pane that passed is gone: the next change checks it, or time");
    let recorded = Refused::new(70, 0, false, false);
    assert_eq!((recorded.from, recorded.wake), (70 + RECHECK, None), "as a recording from before replays");
}
