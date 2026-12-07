//! Model commands as tmux command lines.
use super::format::quote;
use crate::{Axis, Body, Command, Error, Id, Keys, Model};

pub fn lines(keys: &Keys, model: &Model, command: Command) -> Result<Vec<String>, Error> {
    let key = |id: Id| keys.key(id).map(str::to_owned).ok_or(Error::Unknown);
    // A session id needs quotes (`$` starts a variable in tmux's command grammar).
    let target = |id: Id| {
        key(id).map(|key| {
            if key.starts_with('$') {
                quote(&key)
            } else {
                key
            }
        })
    };
    // Names go through tmux's formats: `#` stands for itself as `##`.
    let name = |name: &str| quote(&name.replace('#', "##"));
    let kind = |id: Id| key(id).map(|key| key.as_bytes()[0]);
    Ok(match command {
        // A new session is a new control client's.
        Command::Create { parent }
            if matches!(model.node(parent).map(|n| &n.body), Some(Body::Backend(_))) =>
        {
            return Err(Error::Unsupported);
        }
        Command::Create { parent } => vec![format!("new-window -a -t {}", target(parent)?)],
        Command::Split { pane, axis } => {
            vec![format!(
                "split-window {} -t {}",
                if axis == Axis::Columns { "-h" } else { "-v" },
                target(pane)?
            )]
        }
        Command::Focus(id) => match kind(id)? {
            b'%' => {
                let window = model
                    .node(id)
                    .and_then(|node| node.parent)
                    .ok_or(Error::Unknown)?;
                vec![
                    format!("select-window -t {}", target(window)?),
                    format!("select-pane -t {}", target(id)?),
                ]
            }
            b'@' => vec![format!("select-window -t {}", target(id)?)],
            _ => vec![format!("switch-client -t {}", target(id)?)],
        },
        // Requests: tmux decides sizes from all its clients and reports them in layouts.
        Command::Resize { id, cols, rows } => match kind(id)? {
            b'%' => vec![format!(
                "resize-pane -t {} -x {cols} -y {rows}",
                target(id)?
            )],
            b'@' => vec![format!("refresh-client -C {}:{cols}x{rows}", target(id)?)],
            _ => return Err(Error::Unsupported),
        },
        Command::Close(id) => {
            let verb = match kind(id)? {
                b'%' => "kill-pane",
                b'@' => "kill-window",
                _ => "kill-session",
            };
            vec![format!("{verb} -t {}", target(id)?)]
        }
        Command::Rename { id, name: text } => match kind(id)? {
            b'%' => vec![format!("select-pane -t {} -T {}", target(id)?, name(text))],
            b'@' => vec![format!("rename-window -t {} {}", target(id)?, name(text))],
            _ => vec![format!("rename-session -t {} {}", target(id)?, name(text))],
        },
        // Typed bytes as hex (a NUL survives), 256 to a command as Dispatch's helper does.
        Command::Input { pane, bytes } => {
            let pane = target(pane)?;
            bytes
                .chunks(256)
                .map(|chunk| {
                    chunk
                        .iter()
                        .fold(format!("send-keys -H -t {pane}"), |line, b| {
                            format!("{line} {b:02x}")
                        })
                })
                .collect()
        }
        // tmux streams every pane of the session already.
        Command::Attach { pane, .. } | Command::Detach(pane) => {
            key(pane)?;
            Vec::new()
        }
        Command::Scroll { .. } => return Err(Error::Unsupported),
    })
}
