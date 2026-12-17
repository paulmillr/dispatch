//! Bridge the terminal process and its current conversation to shared chat state.
use super::{Backend, agy, api, codex, sample};
use std::io;

impl Backend {
    pub(super) fn discover_agy(&mut self, now: u64) -> io::Result<()> {
        let allowed = !self.closing
            && self.active("agy")
            && crate::parts::permission::permits(
                &self.policy,
                crate::parts::permission::required("chat.open"),
            );
        let (Some(discovery), Some(native)) = (&mut self.agy, &self.native) else {
            return Ok(());
        };
        let sessions = discovery.step(&native.borrow(), allowed, now)?;
        let Some(sessions) = sessions else {
            return Ok(());
        };
        let vanished = self
            .live
            .iter()
            .filter_map(|(&chat, live)| {
                let binding = &live.binding;
                (!live.retired
                    && live.value.key == "agy"
                    && !sessions.iter().any(|session| {
                        session.found.process == binding.process
                            && session.found.pane == binding.terminal
                            && (binding.session.is_none() || session.session == binding.session)
                    }))
                .then_some(chat)
            })
            .collect();
        self.expire(vanished);
        for agy::discovery::Session {
            found,
            session,
            transcript,
        } in sessions
        {
            if !self.hosts(found.pane, &found.owner, &found.process) {
                continue;
            }
            // A new conversation has no lock before its first message. Keep the
            // original chat when the lock appears so the in-flight send survives.
            let existing = self.live.iter().find_map(|(&chat, live)| {
                (!live.retired
                    && live.value.key == "agy"
                    && live.binding.process == found.process
                    && live.binding.terminal == found.pane
                    && (live.binding.session.is_none() || live.binding.session == session))
                    .then_some(chat)
            });
            let chat = if let Some(chat) = existing {
                chat
            } else {
                self.serial = self
                    .serial
                    .checked_add(1)
                    .ok_or(io::ErrorKind::InvalidData)?;
                u32::try_from(self.serial).map_err(|_| io::ErrorKind::InvalidData)?
            };
            let binding = crate::chat::Binding {
                chat,
                terminal: found.pane,
                process: found.process,
                session,
                transcript,
                directory: found.directory,
            };
            if self
                .live
                .get(&chat)
                .is_some_and(|live| live.binding == binding)
            {
                continue;
            }
            let mut value = self
                .live
                .get(&chat)
                .map(|live| live.value.clone())
                .unwrap_or_else(|| api::ChatValue {
                    harness: "Antigravity".into(),
                    key: "agy".into(),
                    owner: binding.process.encoded(),
                    commands: agy::COMMANDS.iter().map(|s| s.to_string()).collect(),
                    process: Some(api::ChatProcess {
                        pid: binding.process.pid,
                        start: vec![binding.process.seconds, binding.process.microseconds],
                        executable: binding.process.executable.clone(),
                    }),
                    ..Default::default()
                });
            value.conversation = binding.session.clone();
            self.bound(binding, value);
        }
        Ok(())
    }

    pub(super) fn observe_agy(&mut self) {
        let chats = self
            .live
            .iter()
            .filter_map(|(&chat, live)| (!live.retired && live.value.key == "agy").then_some(chat))
            .collect::<Vec<_>>();
        for chat in chats {
            let live = self.live.get_mut(&chat).unwrap();
            let Some(screen) = self
                .native
                .as_ref()
                .and_then(|native| sample(&native.borrow(), &live.binding).ok())
            else {
                continue;
            };
            if live.read.as_ref().is_some_and(|(previous, session, ..)| {
                std::rc::Rc::ptr_eq(previous, &screen) && *session == live.binding.session
            }) {
                continue;
            }
            let shown = codex::native::menu::Screen {
                text: screen.text.clone(),
            };
            let prompt = live.agy.observe(&shown);
            let busy = prompt.is_some()
                || agy::screen::composer(&shown).map_or(live.value.busy, |composer| composer.busy);
            live.read = Some((
                screen,
                live.binding.session.clone(),
                prompt.clone(),
                false,
                None,
            ));
            if let Some((model, effort)) = agy::screen::footer_model(&shown) {
                live.value.model = Some(model);
                live.value.effort = effort;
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
