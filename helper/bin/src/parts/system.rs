//! The `system` part (12): the app's own I/O (system.call: every System operation it did and what came back, the
//! values it made; and the older journal rows), one call each, answered at once. Recording needs nothing more: serve's
//! recorder keeps them with every other frame of the link, so the reactor's capture holds the app's side of the run.
use super::Part;
use crate::surface::Out;
use messages::api::{Call, Command, Outcome, commands};

#[derive(Default)]
pub struct System;

impl Part for System {
    fn id(&self) -> u16 { commands::SystemOpen::PART }
    fn call(&mut self, call: u64, command: u16, params: &[u8], _now: u64, out: &mut Out) {
        let outcome = match Command::read(commands::SystemOpen::PART, command, params) {
            // Only a replay has recorded rows and values to give (the replay crate's peer).
            Some(Command::System(messages::api::command::System::Rows(_) | messages::api::command::System::Values(_))) => Outcome::Unsupported,
            // The app did it and says what came back: nothing to answer (a replay answers the recorded call).
            Some(Command::System(messages::api::command::System::Call(_))) => Outcome::Ok(messages::api::SystemCall::default().encoded()),
            Some(_) => Outcome::Ok(Vec::new()),
            None => Outcome::Error("system params do not read".into()),
        };
        out.result(0, call, outcome);
    }
}

#[cfg(test)]
#[path = "system.test.rs"]
mod tests;
