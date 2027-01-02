//! Bridge Grok's terminal process and the conversation its screen shows to shared chat state.
use super::{Backend, Live, api, codex, grok, sample};
use grok::{Conversation, screen};
use std::io;

/// A Grok chat's own facts.
#[derive(Default)]
pub(super) struct State {
    card: screen::ActivePrompt,
    /// The conversations its process had open when discovery last looked.
    open: Vec<Conversation>,
    /// When its process started, in milliseconds since 1970: the binding's own count is each system's.
    started: u64,
    /// The tokens of its running subagents by their ids, as discovery last read them.
    tokens: Vec<(String, u64)>,
    /// Whether the goal is at rest, where only the screen says so (2.0).
    rests: Option<bool>,
}

impl State {
    /// The open conversations as `grok::discovery::verify` reads them again before each key.
    pub fn sessions(&self) -> Vec<u8> {
        grok::discovery::sessions(self.open.iter().map(|conversation| conversation.session.as_str()))
    }
    /// Whether the keys typed now go to `session`: it is the only one its process has open, or the one the screen proves.
    pub fn proven(&self, shown: &codex::native::menu::Screen, session: Option<&str>) -> bool {
        let found = if let [only] = &self.open[..] { Some(only) } else { screen::shown(shown, &self.open).map(|at| &self.open[at]) };
        found.is_some_and(|conversation| Some(conversation.session.as_str()) == session)
    }
}

/// A transcript page's records and the state it names. A rewind takes back records without shortening the file, so the
/// newest page stands for the whole.
pub(super) fn page(live: &mut Live, generation: &str, parsed: &crate::chat::Parsed) {
    live.merge.reset();
    if live.value.title.is_none() {
        live.value.title = parsed.value.title.clone();
    }
    // The transcript has the model's id; the screen, which wins, its name.
    if live.value.model.is_none() {
        live.value.model = parsed.value.model.clone();
    }
    live.value.compacting = parsed.value.compacting;
    // What an earlier process left running ended with it, and the transcript never says so.
    let started = live.grok.started;
    let runs = |ms: Option<u64>| ms.is_none_or(|ms| ms >= started);
    live.value.shells = parsed.value.shells.iter().filter(|task| runs(task.started_ms)).cloned().collect();
    live.value.subagents = parsed.value.subagents.iter().filter(|agent| runs(agent.started_ms)).cloned().collect();
    live.value.agents = live.value.subagents.iter().map(|agent| agent.kind.clone()).collect();
    counted(live);
    if parsed.goal.is_some() {
        live.value.goal = parsed.value.goal.clone();
        rested(live);
    }
    // The screen's figure comes with the model's window.
    if live.value.usage.as_ref().is_none_or(|usage| usage.window.is_none()) {
        live.value.usage = parsed.value.usage.clone();
    }
    live.generation = Some(generation.to_owned());
    live.merge.receive(&parsed.items.iter().map(|(_, item)| item.clone()).collect::<Vec<_>>(), true, false);
}

fn unified(live: &Live) -> bool {
    live.binding.transcript.as_deref().is_some_and(grok::unified::owns)
}

/// What a walk in minimal mode is told (`screen::Facts`).
pub(super) fn facts(live: &Live) -> screen::Facts {
    // A goal's turns begin with the command that set it or with Grok's own notice.
    let records = live.merge.records();
    let begun = records.iter().rev().find(|item| [api::ChatKind::USER, api::ChatKind::NOTICE].contains(&item.record.kind));
    screen::Facts {
        unified: unified(live),
        pursuing: live.value.goal.as_ref().is_some_and(|goal| goal.status == "active")
            && begun.is_some_and(|item| ["Working on the goal: ", "/goal "].iter().any(|words| item.record.text.starts_with(words))),
    }
}

fn rested(live: &mut Live) {
    if let (Some(goal), Some(rests)) = (&mut live.value.goal, live.grok.rests) {
        goal.status = if rests { "paused" } else { "active" }.into();
    }
}

/// Gives the running subagents the tokens discovery read. Whether that changed any.
fn counted(live: &mut Live) -> bool {
    let mut changed = false;
    for agent in &mut live.value.subagents {
        let tokens = live.grok.tokens.iter().find(|(id, _)| *id == agent.id).map(|(_, tokens)| *tokens).or(agent.tokens);
        changed |= agent.tokens != tokens;
        agent.tokens = tokens;
    }
    changed
}

impl Backend {
    /// The conversation a Grok shows: its only one, the one its screen proves, else the one it showed last while that is
    /// still open (a picker or the dashboard covers it).
    fn grok_shown(&self, found: &crate::process::discovery::Found, open: &[Conversation]) -> Option<usize> {
        if open.len() <= 1 {
            return open.first().map(|_| 0);
        }
        let text = self.native.as_ref().and_then(|native| Some(native.borrow_mut().panes.get_mut(&found.pane)?.screen().text.clone()));
        text.and_then(|text| screen::shown(&codex::native::menu::Screen { text }, open)).or_else(|| {
            let last = self.live.values().find(|live| {
                !live.retired && live.value.key == "grok" && live.binding.process == found.process && live.binding.terminal == found.pane
            })?;
            open.iter().position(|conversation| Some(&conversation.session) == live_session(last))
        })
    }

    pub(super) fn discover_grok(&mut self, now: u64) -> io::Result<()> {
        let allowed = !self.closing
            && self.active("grok")
            && crate::parts::permission::permits(&self.policy, crate::parts::permission::required("chat.open"));
        let running = self.live.values().filter(|live| !live.retired && live.value.key == "grok").flat_map(|live| {
            let transcript = live.binding.transcript.as_deref();
            live.value.subagents.iter().filter_map(move |agent| Some((transcript?.to_owned(), agent.id.clone())))
        }).collect::<Vec<_>>();
        let (Some(discovery), Some(native)) = (&mut self.grok, &self.native) else { return Ok(()) };
        let sessions = discovery.step(&native.borrow(), allowed, now, &running)?;
        let Some((sessions, tokens)) = sessions else { return Ok(()) };
        let mut counting = Vec::new();
        for (&chat, live) in self.live.iter_mut().filter(|(_, live)| !live.retired && live.value.key == "grok") {
            live.grok.tokens = tokens.iter().filter(|(id, _)| live.value.subagents.iter().any(|agent| agent.id == *id)).cloned().collect();
            if counted(live) {
                counting.push(chat);
            }
        }
        for chat in counting {
            self.rebuild(chat);
        }
        let sessions = sessions.into_iter().filter_map(|session| {
            // None before it is past its own first questions (trust this folder, sign in): the tab stays on its terminal.
            let at = self.grok_shown(&session.found, &session.open)?;
            Some((session.found, session.open[at].clone(), session.open, session.started))
        }).collect::<Vec<_>>();
        let vanished = self.live.iter().filter_map(|(&chat, live)| {
            let binding = &live.binding;
            (!live.retired
                && live.value.key == "grok"
                && !sessions.iter().any(|(found, shown, ..)| {
                    found.process == binding.process && found.pane == binding.terminal && Some(&shown.session) == binding.session.as_ref()
                }))
            .then_some(chat)
        }).collect();
        self.expire(vanished);
        for (found, shown, open, started) in sessions {
            if !self.hosts(found.pane, &found.owner, &found.process) {
                continue;
            }
            let existing = self.live.iter().find_map(|(&chat, live)| {
                (!live.retired
                    && live.value.key == "grok"
                    && live.binding.process == found.process
                    && live.binding.terminal == found.pane
                    && live.binding.session.as_ref() == Some(&shown.session))
                .then_some(chat)
            });
            let chat = if let Some(chat) = existing {
                chat
            } else {
                self.serial = self.serial.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
                u32::try_from(self.serial).map_err(|_| io::ErrorKind::InvalidData)?
            };
            let binding = crate::chat::Binding {
                chat,
                terminal: found.pane,
                process: found.process,
                session: Some(shown.session),
                transcript: Some(shown.transcript),
                directory: found.directory,
            };
            if let Some(live) = self.live.get_mut(&chat).filter(|live| live.binding == binding) {
                live.grok.open = open;
                if shown.title.is_some() && live.value.title != shown.title {
                    live.value.title = shown.title;
                    self.rebuild(chat);
                }
                continue;
            }
            let mut value = self.live.get(&chat).map(|live| live.value.clone()).unwrap_or_else(|| api::ChatValue {
                harness: "Grok".into(),
                key: "grok".into(),
                owner: binding.process.encoded(),
                commands: grok::COMMANDS.iter().map(|command| command.to_string()).collect(),
                process: Some(api::ChatProcess {
                    pid: binding.process.pid,
                    start: vec![binding.process.seconds, binding.process.microseconds],
                    executable: binding.process.executable.clone(),
                }),
                ..Default::default()
            });
            value.title = shown.title.or(value.title);
            value.conversation = binding.session.clone();
            self.bound(binding, value);
            if let Some(live) = self.live.get_mut(&chat) {
                live.grok.open = open;
                live.grok.started = started;
            }
        }
        Ok(())
    }

    pub(super) fn observe_grok(&mut self) {
        let chats = self.live.iter().filter_map(|(&chat, live)| (!live.retired && live.value.key == "grok").then_some(chat)).collect::<Vec<_>>();
        for chat in chats {
            let Some(live) = self.live.get_mut(&chat) else { continue };
            let Some(screen) = self.native.as_ref().and_then(|native| sample(&native.borrow(), &live.binding).ok()) else { continue };
            if live.read.as_ref().is_some_and(|(previous, session, ..)| std::rc::Rc::ptr_eq(previous, &screen) && *session == live.binding.session) {
                continue;
            }
            let shown = codex::native::menu::Screen { text: screen.text.clone() };
            let prompt = live.grok.card.observe(&shown);
            let busy = prompt.is_some() || screen::composer(&shown).map_or(live.value.busy, |composer| composer.busy);
            live.read = Some((screen, live.binding.session.clone(), prompt.clone(), false, None));
            if let Some((model, effort)) = screen::model(&shown) {
                live.value.model = Some(model);
                live.value.effort = effort;
                live.value.mode = screen::mode(&shown);
            }
            if let Some((last, window)) = screen::context(&shown) {
                live.value.usage = Some(api::ChatUsage { last: Some(last), window: Some(window), ..Default::default() });
            }
            if let Some(rests) = screen::rests(&shown).or_else(|| unified(live).then(|| screen::halted(&shown)).flatten()) {
                live.grok.rests = Some(rests);
                rested(live);
            }
            live.value.busy = busy;
            live.value.activity = Some(if busy { "busy" } else { "idle" }.into());
            if let Some(queues) = &mut self.queues {
                queues.observe(&live.binding, Some(busy));
            }
            if live.prompt != prompt {
                if let Some(old) = live.prompt.take() {
                    live.value.interactions.retain(|form| form.id != old.id);
                }
                live.prompt = prompt;
                self.rebuild_questions(chat);
            } else {
                self.rebuild(chat);
            }
        }
    }
}

fn live_session(live: &Live) -> Option<&String> {
    live.binding.session.as_ref()
}
