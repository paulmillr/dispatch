//! Google Antigravity CLI, driven through its interactive terminal.
pub(super) mod discovery;
pub(super) mod limits;
pub(super) mod screen;
mod tools;
pub(super) mod transcript;

/// A time of day as agy writes it: 'hh:mm:ss'.
fn clock(text: &str) -> bool {
    text.len() == 8 && text.bytes().enumerate().all(|(i, b)| if i % 3 == 2 { b == b':' } else { b.is_ascii_digit() })
}

/// Which background tasks run now. `known`: those the transcript started and has not said ended, oldest first, with
/// the times they started (`clocks`, by id). `count`: how many agy's footer says run (None: not seen). `rows`: the
/// running tasks its panel lists, newest first, each with its start time and its command as shown (agy lists four).
///
/// The transcript alone lists too many: a task killed in /tasks is reported only with the next turn, and one that
/// died with an earlier agy process never. So when the footer counts fewer than the transcript knows, the tasks are
/// those the panel lists (by start time, else by command), then older ones up to the count: a command run
/// again and again (a dev server restarted five times) left five shells in Chat for the one still running.
pub(super) fn running(
    known: &[messages::api::ChatBackgroundShell],
    clocks: &[(String, String)],
    count: Option<usize>,
    rows: &[(String, String)],
) -> Vec<messages::api::ChatBackgroundShell> {
    let Some(count) = count.filter(|count| *count < known.len()) else {
        return known.to_vec();
    };
    let started = |task: &messages::api::ChatBackgroundShell| {
        clocks.iter().find(|(id, _)| *id == task.id).map(|(_, clock)| clock.as_str())
    };
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut keep = vec![false; known.len()];
    for (clock, shown) in rows.iter().take(count) {
        // A long command is cut at the pane's width.
        let shown = words(shown.trim_end_matches(['…', '.']));
        let free = |i: &usize| !keep[*i];
        let found = (0..known.len()).rev().filter(free).find(|&i| started(&known[i]) == Some(clock.as_str())).or_else(|| {
            (0..known.len()).rev().filter(free).find(|&i| {
                !shown.is_empty() && known[i].command.as_deref().is_some_and(|command| words(command).starts_with(&shown))
            })
        });
        if let Some(found) = found {
            keep[found] = true;
        }
    }
    // The panel lists the newest that run, so the ones it has no room for are older than its oldest row: those
    // first, newest first, then (rows it did not show, or that named no task) the newest of what is left.
    let oldest = keep.iter().position(|kept| *kept).unwrap_or(known.len());
    let mut missing = count - keep.iter().filter(|kept| **kept).count();
    for i in (0..oldest).rev().chain((oldest..known.len()).rev()) {
        if missing == 0 {
            break;
        }
        if !keep[i] {
            keep[i] = true;
            missing -= 1;
        }
    }
    known.iter().zip(keep).filter(|(_, kept)| *kept).map(|(task, _)| task.clone()).collect()
}

/// agy 1.5.23's slash commands, for composer completion.
pub(super) const COMMANDS: &[&str] = &[
    "/add-dir",
    "/agents",
    "/artifact",
    "/browser",
    "/btw",
    "/changelog",
    "/codesearch",
    "/compact",
    "/config",
    "/context",
    "/copy",
    "/diff",
    "/effort",
    "/exit",
    "/fork",
    "/goal",
    "/help",
    "/hooks",
    "/keybindings",
    "/learn",
    "/logout",
    "/mcp",
    "/model",
    "/permissions",
    "/plan",
    "/plugin",
    "/projects",
    "/rename",
    "/resume",
    "/rewind",
    "/schedule",
    "/skills",
    "/tasks",
    "/thinking",
    "/title",
];

#[cfg(test)]
#[path = "agy.test.rs"]
mod tests;
