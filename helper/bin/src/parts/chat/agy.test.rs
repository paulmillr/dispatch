use super::*;
use messages::api::ChatBackgroundShell as Task;

fn task(id: &str, command: &str) -> Task {
    Task { id: id.into(), name: None, command: Some(command.into()), started_ms: None }
}
fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}
fn ids(tasks: Vec<Task>) -> Vec<String> {
    tasks.into_iter().map(|task| task.id).collect()
}

/// Five runs of one command the transcript never said ended, one of them running: the panel's start time names it.
#[test]
fn the_screen_tells_which_of_the_transcripts_tasks_run() {
    let known: Vec<Task> = (1..=5).map(|n| task(&format!("c/task-{n}"), "npm run dev")).collect();
    let clocks = pairs(&[("c/task-1", "04:29:44"), ("c/task-2", "04:29:51"), ("c/task-3", "04:29:57"), ("c/task-4", "04:30:15"), ("c/task-5", "04:30:28")]);
    // The footer not read yet, or counting as many as the transcript (or more: tasks of a part not read): all.
    for count in [None, Some(5), Some(7)] {
        assert_eq!(ids(running(&known, &clocks, count, &[])).len(), 5, "{count:?}");
    }
    assert!(running(&known, &clocks, Some(0), &[]).is_empty());
    // One runs, and it is not the newest: the one the panel lists.
    assert_eq!(ids(running(&known, &clocks, Some(1), &pairs(&[("04:29:57", "npm run dev")]))), ["c/task-3"]);
    // Two run, in the transcript's order whatever the panel's (newest first).
    let rows = pairs(&[("04:30:15", "npm run dev"), ("04:29:44", "npm run dev")]);
    assert_eq!(ids(running(&known, &clocks, Some(2), &rows)), ["c/task-1", "c/task-4"]);
    // No panel read (a pane too short for it): the newest, as many as the footer counts.
    assert_eq!(ids(running(&known, &clocks, Some(2), &[])), ["c/task-4", "c/task-5"]);
    // More rows than the footer counts (a frame between two redraws): never more than the count.
    let rows = pairs(&[("04:30:28", "npm run dev"), ("04:30:15", "npm run dev"), ("04:29:57", "npm run dev")]);
    assert_eq!(ids(running(&known, &clocks, Some(2), &rows)), ["c/task-4", "c/task-5"]);
}

#[test]
fn a_task_without_a_start_time_is_found_by_its_command_and_the_panels_four_rows_are_filled_up() {
    let known = vec![task("c/task-1", "make test-fast"), task("c/task-2", "python3 reproduce.py   --witness\n--again"), task("c/task-3", "sleep 300")];
    // The command as shown: whitespace collapsed, cut at the pane's width.
    assert_eq!(ids(running(&known, &[], Some(1), &pairs(&[("05:25:28", "python3 reproduce.py --wit…")]))), ["c/task-2"]);
    assert_eq!(ids(running(&known, &[], Some(1), &pairs(&[("05:25:28", "make test-fast")]))), ["c/task-1"]);
    // A row that names none of them: the newest.
    assert_eq!(ids(running(&known, &[], Some(1), &pairs(&[("05:25:28", "cargo build")]))), ["c/task-3"]);
    // agy lists its newest four of six running, of seven the transcript knows: the two more are the newest unlisted.
    let known: Vec<Task> = (1..=7).map(|n| task(&format!("c/task-{n}"), "sleep 301")).collect();
    let clocks: Vec<_> = (1..=7).map(|n| (format!("c/task-{n}"), format!("04:32:0{n}"))).collect();
    let rows = pairs(&[("04:32:07", "sleep 301"), ("04:32:06", "sleep 301"), ("04:32:04", "sleep 301"), ("04:32:03", "sleep 301")]);
    assert_eq!(ids(running(&known, &clocks, Some(6), &rows)), ["c/task-1", "c/task-2", "c/task-3", "c/task-4", "c/task-6", "c/task-7"]);
}

#[test]
fn a_clock_is_a_time_of_day() {
    assert!(clock("04:29:44"));
    for text in ["", "4:29:44", "04-29-44", "04:29:4x", "04:29:445", "०४:२९:४४"] {
        assert!(!clock(text), "{text}");
    }
}
