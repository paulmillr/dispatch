# Native integrations

Rules every integration follows: server jobs and agent processes belong to their servers and agents; Dispatch only
presents them. Detaching, closing, quitting, forgetting a host, and resetting permissions never kill remote work.
Reconnect and retry never create replacement jobs, replay commands, or resend input whose delivery is uncertain.

What runs, is read and is written on each machine is in [security](security.md). `mux.*`, `chat.*`, `pty.*`, `ssh.*`
and `local.*` name helper commands ([protocol](../helper/protocol/messages/README.md)).

## tmux

Launch with `tmux -CC new-session -A -s work` from a plain terminal tab. A control stream is followed only while the tab's foreground program is tmux itself, or ssh, mosh or
Dispatch's `ssh` viewer carrying it. Any other stream stays the terminal's plain output: one printed by another
program, one under a program such as `et` or `docker exec -it`, one in the background, and one the helper cannot
verify (it only notes why in its log). tmux windows become tabs that keep their server splits, and a tab
moved to another space keeps them.

- **Close tab** (⌘W, a tab's ×, its menu), as the phone's. A tab whose every pane runs an agent with its turn over
  ends at once (`AppDelegate.agentsFinished`). Otherwise the tab goes at once and the helper checks it without closing
  anything (`mux.dismiss` with `check`):
  - verified idle (foreground, background and stopped jobs): it closes, or detaches if work started since;
  - busy, or not known, such as a host out of reach: it asks "Close “name”?" with Terminate, Detach and Cancel, naming
    the agent and its state (`AppDelegate.closeServerTab`).
  - A programmatic close never asks: busy work detaches. Close space, Detach, and quit always detach.
  - A window still on its way to its SSH host's space goes with the space it leaves when that closes or detaches. One
    the user moved out stays.
  - A native tab's close asks instead of detaching (`AppDelegate.confirmClose`), and so do closing a native space, the
    window's close button and Quit. It is busy when its program is not at a prompt or its tty holds any process
    besides the shell, a job stopped with ⌃Z or in the background included.
- **Double Ctrl+D in Mac Chat** with an empty draft and an idle agent removes its tab and selects its neighbor at
  once. The terminal and chat connection stay alive while `/quit` finishes; then the terminal closes under the
  idle-job rule. A refused quit, a lost connection, or an exit not confirmed 6 seconds after delivery restores the tab
  and reports the failure, without retrying. If the topology already shows the terminal gone, its view is released
  even when quit's reply fails; that does not confirm the command's delivery. Busy agents and agents without `/quit`
  switch to Terminal. Files takes the same pair from whatever has the keyboard except a text field
  (`FilesCoordinator.exitFromFiles`).
- **Quit and local shells.** When the local helper ends, its shells get a hangup and up to 0.7 s to finish their exit
  work before any still running is killed. Killed at once, zsh leaves `~/.zhistory.LOCK` behind, and the next zsh
  waits 10 s for it.
- **Handoff.** A successful handoff closes the launching tab, over SSH too. The tmux gateway lives while native panes
  need it. A failed attach leaves the
  terminal usable. A typed `tmux -CC attach` opens just the attached session, even when only the interactive shell can
  find tmux on `PATH`; reconnecting uses the verified server's own tmux executable when available.
- **A new size.** tmux tells a pane's size apart from its output, so a full-screen program's redraw can arrive before the
  size it was drawn for. The helper captures the alternate screen again after each new size
  (`helper/bin/src/native/capture.rs` `resized`): otherwise rows stay out of place and Chat no longer finds the agent's
  prompt. A program on the primary screen is not captured again, since that would lose the shell's prompt marks.
- **Starting a server.** Only making a space does (`mux.create`): with no tmux server running it starts one with one
  detached session. Opening and every reconnect only connect to a server that runs.
- **Sessions and space names.** A tmux session shows as a space (a group of its windows, `@dispatch-window`). A space
  renamed in Dispatch keeps that name. Otherwise the session's own space shows the session's name when someone chose
  it (read live), and every other space follows its first pane's folder, as a plain space does
  (`helper/multiplexers/src/tmux/affinity.rs` `display`). With no folder known it shows the name stored when Dispatch
  first grouped the window.
  - A server opened by its socket (every reconnect and the iPhone) shows every session. On tmux's `%sessions-changed`
    the helper lists them again and attaches a control client to each it never had one for
    (`helper/bin/src/native/tmux/find.rs` `rescan`), so a session the app detached stays detached. With every session
    detached no notification comes, and a session started meanwhile shows at the next open.
  - When the oldest window closes, tmux's session key can name a different window group on the next login.
    The Mac matches the surviving groups by their windows when the old keys no longer cover the saved spaces.
    It publishes the server's spaces together so a partial restore leaves the saved layout available for retry.
    A saved space whose windows are in several groups keeps the group it had, else the one with most of them. One
    whose windows all joined another space, or are all detached, is waited for 3 s; then the server's spaces show as
    they are (`HelperWorkspace.finishPartly`).
  - A typed `tmux -CC` hands over its own session only.
  - A session another connection to that host already shows stays one space. `ssh` and `tmux -CC attach` typed again in
    another tab select it, the new client detaches, and its login closes like any handoff's
    (`HelperWorkspace.yields`). The connection that shows it must answer first (`SSHLinkTimeout`): one whose link died
    keeps nothing back, and the session opens over the new login.
- **Detached** sidebar items reattach to the original client or session, never a replacement. The list lasts only for
  the current run. Tabs move only between spaces on the same backend connection.
- **Installing.** Dispatch never installs tmux: it comes from the system's packages. Dispatch for iPhone shows the commands
  (`Mobile/Hosts/MultiplexerHint.swift`).
- **New tmux windows and panes** (New tab, splits, a new space on the server) with nothing to run of their own start
  what `tmux new-window` would: the server's `default-command`, else a login `default-shell`.
  - Dispatch's integration then reaches them only through variables any shell may inherit (`new-window -e`): zsh's
    `ZDOTDIR` wrapper files and, on the Mac, exported bash functions, fish's `XDG_DATA_DIRS` and Ghostty's zsh and
    fish integration. What only the prepared shell's own start consumes stays out (`SHELL`, `ENV`, `BASH_ENV`,
    `HISTFILE`, the bash startup variables): a later `sh` would read `ENV`. Variables the prepared command removes are
    set empty, since tmux cannot unset one.
  - Only when the server would start the very shell the helper prepared does the pane start the helper's prepared
    command, with all of its integration.
  - So under a `default-command` or a different `default-shell`, a bash or fish pane on an SSH host has no typed
    `claude`, `codex`, `pi` and `agy` functions, and a Mac bash pane no Ghostty prompt integration.
  - A launch (an agent, a program) runs as given whatever the server's defaults. Settings › General › Tabs & spaces ›
    Shell applies to plain local tabs only.
- **Prefix keys** (Settings › Keyboard): a tmux tab answers its server's own prefix table for the tab's session:
  `prefix`, `prefix2`, `repeat-time` and `list-keys -T prefix`.
  - The helper reads it (`mux.prefix`) when the session first shows (up to three tries), after every ended prefix
    sequence and after a reattach. tmux tells a control client of no option or key table change, so these are the only
    refresh points. Until the first answer the tab uses tmux's defaults; a prefix of `None` turns prefix keys off.
  - A binding becomes a Dispatch action only when it does what tmux would: `new-window` and `split-window` with no
    options but `-c "#{pane_current_path}"`, a bare `kill-pane`/`kill-window` (also behind `confirm-before`), prompts
    that only rename or find a window, and the other default bindings. Single-reply pane, window and layout commands
    go to the server as they are.
  - A command that holds a shell's command, pipe, substitution or redirection character, a `{ }` block or a control
    character is refused before anything is sent (`PrefixTable.sendable`, the helper's own rule).
  - A window index selects that server window whatever `base-index` and gaps make the tab's position.
  - Any other binding is refused with a beep and a note naming the key and its command, never replaced by a different
    action. The badge over the terminal shows the key that armed the prefix, and the ⌘/ sheet lists the space's table
    without the refused keys.
  - Control-mode input never passes through tmux's key tables, so root-table (`bind -n`) and custom tables are not
    used.
- **Pane directory:** a tmux tab's folder is the pane's `pane_current_path` as of the helper's latest read. The
  helper's control client subscribes to it (`refresh-client -B`), so a `cd` is read again within tmux's one-second
  check; a folder the shell reports itself (OSC 7) is kept until the server's changes.
- **Pane focus** is Dispatch's own: another tmux client selecting a pane does not move the pane a tab shows. tmux ≤
  3.7 keeps a pane per control client (`refresh-client -f active-pane`). tmux 3.8 removed that flag and shares each
  window's active pane, so the helper remembers the pane Dispatch focused and keeps it when a read caused by others
  shows another (`Client::chosen`). A window Dispatch never focused follows the window's active pane.
- **Versions:** the tests run the tmux pinned in
  [`scripts/test-tools.lock.json`](../scripts/test-tools.lock.json). tmux ≥ 3.7 reports bracketed-paste state. Older
  servers fall back to paste markers, with a Chat warning that readiness can't be verified; ownership, copy-mode,
  disabled-input and synchronized-pane checks still apply.

## SSH

OpenSSH owns host keys, identities, aliases, ports, and jumps. **Remote helper** (Settings › Features, on by default;
off is plain SSH) decides whether to upload the helper, and **Auto-confirm uploads** (off by default) whether a new
host asks first. Escape or a timeout aborts the `ssh` rather than silently falling back to plain SSH. Consent, grants,
what the helper checks before it runs and what it may read and change are in [security](security.md#ssh-integration).
Dispatch for iPhone has a **Helper** switch per host and shows why a helper cannot be used ([Plain
SSH](ios.md#plain-ssh)).

- **Helper:** the bundled Rust helper (macOS 14+ on Apple silicon, Linux arm64/x86-64) needs no remote compiler or
  Python. A host it does not support gets ordinary SSH; Dispatch remembers that for the login (Settings › Hosts:
  "helper not supported here") until one of its choices changes.
- **Setup after login:** a typed `ssh` in a Dispatch terminal runs as `dispatch-helper ssh` (`helper/bin/src/cli.rs`
  `login`).
  1. It asks the app for consent before it connects; only `ssh -G` has run by then.
  2. Its own ssh starts a private master (`-N`), which authenticates in the terminal and goes on in the background.
     The account and configuration are checked again once it has.
  3. Over the master, one exec channel per step, it reads the host's platform (`uname`) and starts the helper from its
     cache, which verifies the cached file first. A cache without it gets the upload, then the start again
     (`helper/bin/src/bootstrap.rs`).
  4. That helper's channel is the session the app keeps, and the tab becomes a terminal of that helper, in place of
     OpenSSH's own.
  - An upload that fails for a reason another attempt can fix runs once more, and so does a helper that ended before
    it greeted without a reason that would repeat. Any other failure says why and opens the ordinary shell over the
    same master, so nobody logs in twice.
- **Setup on a slow link:** the setup's steps share 60 s. The upload is paced by the link instead: it fails only when
  ssh takes none of it for 25 s, and its time does not count against the other steps.
- **A home folder that cannot run programs** (mounted `noexec`, or blocked by policy): the helper runs from
  `$XDG_RUNTIME_DIR/dispatch` instead, only for a grant without agent hooks ([security](security.md#ssh-integration)).
  What runs `~/.dispatch/bin/dispatch-helper` cannot: agent hooks, the typed agent functions, and Chat's New chat.
- **Consent covers the connection opened:** the master is resolved again (`ssh -G`), because `Match` rules can send it
  to another host, account, key or proxy than the typed command. Any difference besides the options Dispatch sets
  itself (`LoginKind::differences`) keeps the helper off, and the login runs plain `ssh` after saying why. A
  reconnect's login is checked the same way but has no plain-SSH fallback: its shell resumes only over a master
  Dispatch verified, so it stops before logging in and such a connection is reopened by hand.
- **Grants are per configuration.** Hosts that share a sidebar card share presentation only; each connection keeps its
  own generation and grant. Conflicting machine identities split the card, and once identified a card is one machine
  and account. Reductions take effect immediately, while the shell and jobs stay. Increases apply on the next explicit
  connection. Helper updates keep existing grants, but a new capability needs a new choice. Reset, Forget and Reset
  all revoke live grants and clear saved choices without touching remote jobs.
- **Passthrough:** noninteractive commands, RemoteCommand, a configured master of your own, tunnels, and subsystems
  run as plain SSH. `ssh -tt host cmd` can be enhanced. Arguments are read as OpenSSH reads them, options after the
  destination too, unless `--` came before it. OpenSSH keeps the first value it reads, and a destination's user and
  port count as read where it stands, so a later `-l`, `-p`, `-o User` or `-o Port`, which OpenSSH ignores, is
  dropped. Whether a running ssh is a login follows ssh's own terminal request: the last of `-t` (twice: forced) and
  `-T`, and `-o RequestTTY` only before either. Nested interactive SSH stays plain and suppresses outer-host agent
  discovery. Clones use `ClearAllForwardings=yes`.
- **Session options on Dispatch's channels:** helper channels over the master (`-F /dev/null`, master only, never a
  fresh login) send the variables the login sent with `SendEnv`, with the values of the terminal `ssh` was typed in,
  not the app's. They never ask for a PTY or agent forwarding. The shell a reconnect resumes sends the same variables,
  and forwards the agent exactly when the connection does.
  - A login Dispatch only observes (`/usr/bin/ssh` typed by its path, `command ssh`, an `ssh` a script runs) is the
    system's own `ssh`, and on macOS 27 no other process can read a platform binary's environment: its reconnect sends
    no `SendEnv` variables. Nothing stands in for them: the host's copy is the host's word, the terminal's starting
    environment misses what the shell exported since, and a shell hook misses a prefix assignment, a subshell or a
    script. Linux hosts show the environment.
- **Relative paths:** OpenSSH resolves `-F ./config`, `-i key`, a relative `IdentityFile`, `ProxyCommand ./script` and
  `Match exec` from its working directory. Dispatch keeps the local folder `ssh` was typed in with the connection and
  runs every later ssh for it from there: a reconnect, a new tab's clone, the New space probe and Remove Dispatch. For
  a connection saved without that folder, or a plain `ssh` Dispatch only observed, such paths may not resolve.
- **Shell integration** keeps user aliases and functions, resolves executables through the caller's `PATH` (skipping
  Dispatch's shims, also when a typed agent's launcher starts it), and never wraps `sudo`.
- **Keepalive:** the master Dispatch starts sends an OpenSSH keepalive every 15 s and gives the link up after 8
  unanswered: a link that died while idle ends in about two minutes, while a 40 s outage is survived. A connection
  with its own keepalive keeps it.
- **Stats** never start or keep an SSH connection. Latency is the round trip the helper measures on the open
  connection and sends when it changes (`ssh.rtt`), not ICMP; the app never probes. Short requests to a host wait 3 s
  plus ten of its last measured round trips, at most 30 s, and at least 10 s without a current reading
  (`SSHLinkTimeout`).

### Reconnect

**What is saved.** Quit saves remote hosts, layouts, and plain local spaces to `~/Library/Application
Support/Dispatch/host-session.json` (unless Settings › General › **On launch** is Start fresh), with every tab's view
(`RetainedTabView`). They reopen disconnected, with no automatic login. Tabs keep their placement, loaded Chat history
and drafts across transport loss.

- With **On launch** set to Reopen spaces and history, a normal quit also saves each tab's chat as far as it was
  loaded (`SavedChatStore`; never mid-session, so never after a crash). It is back on its tab as a retained
  conversation, sending paused, until its agent binds again. A read of the same conversation merges into it; another
  conversation replaces it.
- A plain tab's agent ended with the app, so its tab shows its terminal and the chat stays in the mode switch's menu.
  A tmux tab whose chat showed shows it again: a local one once its server's spaces are back, a remote one
  once its host reconnected.

**What recovery checks.** It verifies the SSH configuration, grant, account, machine and boot again over a fresh
connection, so a host restarted since fails it. tmux reattaches to existing servers and panes only; a missing
server stays an error. Chat rejects reads and input from the old connection, and queues stay paused. Direct
`/usr/bin/ssh` and plain-SSH connections get no managed recovery.

**Gone tabs.** When the server still runs but no longer has some saved panes, the reconnect goes ahead. Each tab whose
terminal is gone stays where it was, marked gone (`TerminalTab.gone`), with its output, transcript and Files view,
read-only.

- Its strip says it is no longer on the host and offers Close tab, not Reconnect.
- Its old ids may name other nodes, so the server is never asked about it: it has no terminal, it gets a window with
  no server node (`ContainerTab.goneNode`), and closing it only removes it here (`Workspace.removeGone`).
- A tab counts as gone only from a topology sent after the helper confirmed the reopen: an earlier one can predate the
  restore. Gone tabs are saved with the layout until closed.
- A space a 0.1.11 build saved names its tmux server in a way this helper cannot read. It reopens on the account's
  default tmux server and says so, which does not fail the reconnect, and is saved under that server's own key from
  then on. With no such server running, the reconnect fails, saying how to open its sessions with New Space.

**A failed attempt ends.** A restore that fails or is cancelled waits for the agent hook installs it started only as
long as one reply may take (`ChatCoordinator.settleIntegrations`), and not at all once cancelled, then drops them: a
host that stopped answering would otherwise keep the attempt, and with it every host's next Reconnect and installs.

**When a helper ends.** If this Mac's helper ends under its tabs, their panes ended with it: each tab keeps its last
screen, read-only, and names no node a new helper might number the same. A host whose helper sends a message the app
cannot read loses that connection alone.

**The strip is the whole reconnect** (`SSHReconnectOverlay`): it opens no space or sheet, changes no selection, and
the tab keeps what it showed readable, scrollable and selectable under it; other tabs, spaces and windows stay usable.

- The login runs in a terminal of this Mac's helper (`helper/bin/src/parts/ssh/replace.rs`), and OpenSSH asks through
  askpass ([security](security.md#reconnect-askpass)). The strip of every tab of the host shows the prompt as ssh
  words it: a secure field (Return sends, Esc cancels), Yes and No for a confirmation, or a notice while a security
  key waits for a touch. The field takes the keyboard only in the tab Reconnect was asked from; for a host with no tab
  open, the active tab shows it. The same question after an answer shows as a retry. A restored SSH tab logging in
  again asks the same way.
- **Log** opens the host's reconnect log under the strip, in that pane only: the attempt's steps with their times,
  ssh's own output and its prompts. Copy copies it.
- Saved spaces with no launcher left (restored at launch, or their login tab closed) reconnect without a login tab:
  this Mac's helper opens the host itself, and the connection outlives every pane (`SSHCoordinator.restore`).

**A failed login says why.** The helper runs the login in the authentication terminal (`ssh -f -N`, a master on a new
control socket), then `ssh -O check` once, and answers with a reason read from what that terminal shows
(`helper/bin/src/parts/ssh/replace.rs` `failed`):

- The login itself failed: ssh's last line. A refusal (a password or key not accepted, a changed host key) waits for
  Reconnect; any other failure counts as an unreachable host, which automatic reconnect tries again.
- The login succeeded but left no connection: whether ssh's background connection ended or never opened its socket, or
  the socket did not answer, and the line ssh printed before that, such as a forward whose port is taken. This also
  counts as unreachable.
- ssh printed nothing: its exit status.

**Reconnect automatically** (Settings › Features › Remote helper, off by default) recovers a connection that dropped
while Dispatch was running:

- It starts only after the launcher reports a transport loss with no exit status or receipt, never after Disconnect, a
  normal exit, or a launch restore.
- Attempts run the same verified recovery but show nothing: the remembered grant only, and OpenSSH with
  `BatchMode=yes` (keys and the agent).
- An unreachable host is retried 2 s, 4 s… up to a minute apart, and at once on wake or a network change. So is a
  login whose later steps did not finish in time: a setup another attempt can fix, a replacement shell that did not
  start, or retained spaces that did not restore (30 s plus 30 of the host's last measured round trips, at most 120 s;
  60 s without a reading).
- Retries for that drop end, leaving the Reconnect bar, when OpenSSH refuses the login (a password, passphrase, or
  changed host key), a later recovery step fails for another reason, the login tab is closed, or you choose Reconnect, Cancel, or Disconnect.
- While a tab shows the Reconnect bar it is the one notice: Chat's status line waits
  (`SSHReconnectController.showsBar`), and the window's error bar (`HelperErrorBar`) drops a request that failed as
  the connection went down once that helper is kept for the reconnect. Any other error stays there.

## Chat

Codex, Claude Code, Pi, Antigravity (`agy`) and Grok Build (`grok`) attach to the agent already running in a local terminal, tmux
pane, or SSH session (remote discovery needs that connection's Chat grant, the Agents box of the consent sheet).
Terminal and Chat share that process. A verified conversation opens Chat in its tab unless the user chose a
view there or Settings › Features › Chat mode › Open agents in is Terminal; the tab's Chat switch shows it. An agent
without a conversation before its first message (Antigravity) opens Chat as its verified process, once its prompt
shows. While the helper reports a native dialog (the chat state's `dialog`: Codex's own `approval`, Antigravity's
`startup`) the tab stays on its terminal.

- **Which chat a tab shows:** the one the host's chat list names for its pane (its first row with that terminal). On
  the Mac a host's tabs read one list between them (`ChatLink.share`); the phone's conversations each read their own.
  The tree's `chat` is not used for this on the Mac: it leaves out a harness the user turned off, a chat whose
  connection failed and a pane two chats claim. A chat the helper refuses because its discovery has not completed is
  tried again with the next list.
- **Discovery cadence:** an agent's discovery looks at once when a pane's foreground programs change, and at most once
  a second while such a pane prints (`helper/bin/src/process/discovery/worker.rs` `PAUSE`), so a session that only
  shows in an agent's output binds up to a second later. A running Pi or Claude whose registration does not read (being
  written, not there yet) is looked at again shortly, since one that waits quietly prints nothing. Claude's reads every pane's foreground programs, since a
  native install runs as `…/claude/versions/<version>`, whose name alone does not say it is Claude.
- **Which programs a terminal runs** is sampled every 350 ms: another foreground job is read at once, output alone at
  most once a second (`native.rs` `PACE`), since each read lists every process of the machine.
- **A tmux pane whose check fails** (its program replaced itself while it was read: a launcher becoming its agent) is
  checked again after 0.25, 1 and 5 s (`parts/mux.rs` `AGAIN`), then only when something changes. An agent that waits for
  its user changes nothing, and its chat stayed missing until it printed again.
- **Ownership:** discovery must verify both the process and the conversation. A matching directory, inherited tmux
  environment, or coincidental PID proves nothing. Ambiguity (e.g. multiple main Codex rollouts) pauses input but
  keeps the transcript and draft. Codex guardian reviews and subagents are excluded. A direct registered SSH
  connection outranks its enclosing pane.
  - An agent started by a helper that was deleted since (**Remove helper…** on a host whose tmux keeps running, then a
    new connection) is still verified: its launcher counts under the path it was started by with ` (deleted)`, as Linux
    names it (`process.rs` `deleted`). That name passes no check of a program's name or file, so an agent whose own
    executable was deleted or replaced while it runs is not found until it restarts.
- **Transcript:** a re-read of the same transcript file adds only records the chat lacks. History is replaced only
  when its file was replaced or shortened, or for another branch (Pi's tree). A replacement that shares records with
  the shown turns is merged, removing only what the page proves gone, so remaining rows, expanded groups and the
  reading position stay. A conversation continued under a new id keeps its rows. The helper seals older records in
  blocks as a chat grows, which can leave only a new message among the open ones: the link (`ChatLink.replace`) reads
  the blocks sealed since it last showed the chat and goes on from them, so a seal is never taken for another branch.
- **Background task reports (Claude Code):** each starts a turn of its own. A finished command or agent and a monitor's
  event show as a step, with the outcome (`HelperChat.Record.taskReport`), under the agent's message before that turn
  (`ChatTurnLoan`): in the Mac's step group, and on the iPhone in the working row and message details, not in the
  thread. An agent's interim "is waiting on its own background work" stays a notice, and a run of adjacent notices shows a repeated text once, with a count (`ChatNoticeFold`).
- **Hidden terminal:** a chat tab that shows its transcript has a hidden terminal like any other
  ([architecture](architecture.md#what-crosses-the-link)): its screens come at a falling rate, and the current one at
  once when Terminal shows.
- **Input:** destinations are revalidated before paste and Return, and uncertain delivery pauses for review instead of
  retrying. Only an explicit user action switches to Terminal.
  - A paste and its Return are two writes, 0.3 s apart in tmux, and a link can end between them; the text left in the
    agent's prompt refused every later message. A helper that closes first finishes the message it is typing (at most
    3 s, `FINISH`), and its terminals wait for it. After one that was killed, a send whose exact text the settled prompt
    already holds only presses Return, and an uncertain queued message found there goes on by itself (`leftovers`).
  - **Two devices at one agent take turns.** In tmux each device's helper types into the same prompt, and two that sent
    within about 20 ms both found it empty and joined their texts. A helper now has the agent to itself from before it
    reads the prompt until its Return is written (`turn`; the lock is `~/.dispatch/run/typing.lock`,
    [security](security.md#terminal-content-clipboard-and-links)). A walk that waits for the user gives it up. The system
    frees it when a helper ends, and after 10 s (`TURN`) the other types anyway: that helper froze. Without the lock (a
    home that has none) each types as if alone. What a person types in the terminal takes no turn, nor does what goes over
    an agent's own connection (Codex's App Server, Pi's bridge).
  - Text on the screen refuses a send only once it has stayed for a second: right after a message the prompt still shows
    that one.
  - An agent exit does not confirm command delivery: a refused or uncertain `/exit` or `/quit` keeps its draft, even
    when the exit event arrives first. Multiline text starting with `/` or `!` stays literal.
  - In a helper's own terminal, Return after a paste waits until the agent has read the paste and one poll more (every
    10 ms, at most 5 s, ownership checked again each time), so an agent that exits at the end of a paste leaves no
    Return for the shell that resumes.
  - Text typed into Claude Code's, Codex's or Pi's prompt in Terminal moves into the Chat draft when Chat shows, once
    the prompt on screen (Pi: the editor its bridge reports) holds what the keys say was typed, compared without white
    space since rows wrap anywhere. Keys that lose track of the text (arrows, Tab, Esc, ⌥⌫), a paste the agent folds,
    or text typed elsewhere leave it there, and it blocks submission (`terminal_draft`; Codex's prompt is not read on
    sending, so Chat's message would join what is there).
  - A strip above the composer then quotes that text, with **Clear** and **Open in Terminal**. A refused send tries
    the move again; nothing is sent, and the draft holds both. Clear also resumes a queue that refusal paused.
  - A bare `/resume` switches to Terminal for the agent's session picker, and Chat follows the conversation picked
    there. A command Chat has no workflow for is typed into the agent as it is.
  - Codex's single-choice settings menus (footer `enter select · esc back` or `enter open · esc back`: `/permissions`,
    `/usage`) become Chat questions, except the model picker's, which `/model` walks. Any other Codex screen covering
    its composer (`/hooks`, `/config`, `/experimental`, `/resume`, the `/diff` pager) asks for attention while it is
    open: Chat types nothing, since Return would pick the menu's selected choice (a message still goes over the App Server), and switches to Terminal when a
    command it typed in the last 5 s opened it.
  - Claude Code's `/usage` opens a panel and writes nothing to the conversation: Chat types it, reads the panel once
    it has settled, types Escape (the only key it types there: the panel's letters act) and shows the report as the
    command's result (`menu::Usage`). Claude's other panels (`/config`, `/status`, `/help`) and dialogs report `dialog
    open` in its session registry: Chat shows the banner, stops waiting for the command, and switches to Terminal when
    it typed that command in the last 5 s.
- **Approvals and questions** are bound to the live request, process, and conversation. They never migrate, replay, or
  let one approval cover a later request. Main-session Codex approvals and Claude approvals/questions need Dispatch's
  agent hooks ([security](security.md#agent-chat)); agents must restart to load them, and remote hooks also need the
  hooks grant and a home folder that can run programs. Codex questions and side-conversation approvals use native App
  Server requests and events. VoiceOver announces a permission request, a question and a finished reply in a chat on
  screen (`ChatAnnouncement`). Keys: [mac_ui](mac_ui.md#composer-keys).
- **Queue:** messages keep their send order and their conversation/process binding. Delivery waits for Terminal view,
  menus, questions, approvals, history loading, and open side sheets. Stop pauses the queue until Resume. A send Chat
  refuses for a reason that passes waits in the queue ([architecture](architecture.md), Delivery); any other says why in
  the status row and the draft stays. A queued message the agent keeps refusing stays queued and says why from the third
  refusal on (`ChatQueued.error`). One the agent never shows it took holds back the next for at most 30 s. After the agent exits, the queue says its messages were not
  sent and offers Copy All and Discard All.
  - Steer adds the message to the running turn: Codex takes it as `turn/steer` and Claude Code as text typed mid-turn,
    both without stopping the turn; Pi takes it after the current tool, as part of the same turn; Grok ends the turn for
    it, unless its own setting says to take it in ([Grok Build](#grok-build)). While the agent is idle the same key sends
    an ordinary prompt.
  - *Who holds it.* The host, as soon as it takes the message, so it goes while this device is offline, asleep or elsewhere:
    its queue store for Claude Code, Pi, Antigravity and Grok ([architecture](architecture.md), Held queues), Codex's own queue
    for Codex (locally, or with the `agent.queue` grant over SSH). The Mac and the iPhone follow one rule
    (`ChatDeliveryPolicy.runsFromApp`): the app itself sends only what no queue takes, shell commands (iPhone) and Codex's
    commands, and on the Mac a message the host refused, once the agent is idle. An entry Codex took never falls back to
    terminal input.
- **Subagents:** while an agent's subagents run, the composer shows their count, and the count opens one row per
  agent: its type and how long it has run, and for Claude and Grok also its task and the tokens in its context, counted as
  the chat's own figure (`chat_value.subagents`; Codex and Antigravity send types only, `chat_value.agents`). Claude's come
  from the files it keeps of each (`claude/subagents.rs`), looked at every 2 s while a client shows the chat. What the activity says then is in [architecture](architecture.md#chat),
  Agent activity.
  - Codex and Claude report them with SubagentStart and SubagentStop hooks; for Claude also those its transcript says
    run, for a helper that started after their hook, such as a phone's after it reconnects.
  - agy has no subagent hooks: those its transcript launched with `invoke_subagent` count until a system message says
    they went idle or were canceled. The panel agy draws under its prompt wins while it lists them, since a cancel in
    `/agents` reaches the transcript only with the next turn. A conversation resumed in a new process runs none.
- **Background shells (Claude Code):** the count beside the subagents' opens one row per shell: what Claude said it does
  (else its command), its command, and how long it has run. They read from the transcript only (the Bash result names
  the task; its notification or `TaskStop` ends it). While only they run the chat says "working" and messages go at
  once: Claude's own status is then `shell`, which the helper reads as idle. A conversation resumed in a new Claude
  process drops the shells of the old one. The iPhone shows their count on its working row.
- **Agent limits (Claude Code, Codex, Antigravity, Grok):** the activity popover (a click on "thinking"; on the phone, the
  unfolded working row) shows the plan's usage windows, only those the agent reports, read with `chat.limits`.
  Consent, how often and what each read touches: [security](security.md#agent-chat). Antigravity reports a 5-hour and
  a weekly window for each group of models; both apps show Gemini's alone (`ChatLimitWindow.shows`).
- **Side conversations:** `/btw` is a read-only fork and `/side` a full-permission fork, for local/remote Codex and
  local Claude. Chat treats them as its own only where the helper lists the command. Their replies stay out of the
  parent transcript, and closing the sheet ends the child process; once an answer is in or coming, Escape must be
  pressed twice.
  - A fork runs on the parent's provider, model and effort, never the configuration's defaults. One Codex reports on
    another model or provider fails instead of answering. Which options and variables the child gets, and
    `DISPATCH_SIDE_ENVIRONMENT`: [security](security.md#agent-chat).
  - Not carried over: the parent's permissions given on its command line or changed while it runs, Codex's service
    tier, and Claude's own command-line options (`--settings`, `--mcp-config`, `--permission-mode`).
  - A Codex started with `--profile` (or `-c profile=…`) has no side conversations: its child `app-server` cannot load
    the profile, so it might run on another provider. Its model picker lists the models without the profile.

### Per agent

Observed CLI behaviour names the version it was seen in; the pinned versions are in
[`scripts/test-tools.lock.json`](../scripts/test-tools.lock.json), fixtures in
[testing](../test/README.md#agent-chat-fixtures). Which hooks and files Dispatch installs is in
[security](security.md#agent-chat).

#### Codex

- **Hooks.** Process exit, a verified change of conversation or process, and native `thread/closed` clear running
  subagents; an ordinary turn ending or transcript refresh does not. Compaction status comes only from the App
  Server's `contextCompaction` items. Discovery audits existing installations without editing them; enabling the
  integration appends any missing Dispatch hooks while preserving existing handlers.
- **Private App Server.** Local launches through shell integration use one with the native TUI. Chat follows the main
  thread across `/new` and `/resume` and ignores ephemeral threads. Explicit `--remote` endpoints keep their own
  server. Older CLIs and unsupported flags stay Terminal-only. Dispatch never enables experimental flags.
- **Input goes over the private App Server** (`Connection::tell`): a message as `turn/start`, a steered one as
  `turn/steer` naming its turn, Stop as `turn/interrupt`. Codex answers whether it took it, and the TUI's own prompt and
  menus do not matter. What it refuses is typed instead; what it never answers is uncertain, and not typed.
  - The turn names the service tier as the TUI does (the conversation's, else the model's default). Left out, Codex
    0.179 kept none, and a later switch to a model whose default is its fast tier ran there.
  - Stop does nothing while no turn runs: typed, it was Ctrl-C, which quits an idle Codex.
  - A model or effort goes as `thread/settings/update`, for this conversation only: Codex's menu also saves it as the
    default of every new chat. The TUI shows the change, and closes a menu it had open. In Plan mode the helper walks
    the menu all the same, since Codex asks there whether an effort is for that mode only; and to and from
    Ultra, which the menu applies to Plan mode too (any other effort leaves Plan mode its own, either way).
    That menu numbers only its first nine rows, and since 0.180 says "GPT-5.6 Sol" where the catalog says "GPT-5.6-Sol"
    (the footer too), so names are compared without their hyphens.
  - Commands still go through the TUI.
  - On the shared daemon, with `--profile`, or with `DISPATCH_CODEX_INPUT=terminal` in the helper's environment, input
    is typed. Codex's prompt is not read then, so a message joins text left there.
- **Codex's own daemon.** A TUI that bypasses shell integration (run by its path, or in a tmux pane outside
  Dispatch's) runs on Codex's managed daemon, which holds the conversation's rollout and outlives the TUI. Chat
  follows it there (`helper/bin/src/parts/chat/codex/connection.rs` `shared`), and of the daemon's threads takes only
  a main one made in the TUI's folder since the TUI started.
  - Anything ambiguous binds nothing: several such threads, none yet, or a conversation the TUI resumed or began
    elsewhere. Such a TUI binds once its `/status` shows the conversation; Codex 0.178 shows it in a tabbed panel,
    which the helper reads tab by tab and closes when Chat sent the command.
  - A bound chat whose daemon starts another thread its TUI could show lets go and identifies again; it never takes
    another TUI's conversation.
- **Profiles.** The private server cannot load a profile (`-p`/`--profile`), so such a TUI runs with `--no-daemon` and
  the launcher says why. Chat then works through the terminal, without the native queue, live diffs, `/btw` or
  `/side`. The same settings given as `-c key=value` keep the private server.
- **Live diffs** need an accessible App Server (Unix socket, the helper channel, or an unauthenticated local
  WebSocket); partial diffs need Codex's `features.apply_patch_streaming_events`.
- **Order.** A native chat shows two sources: its rollout's recent page and the running turn from the App Server. The
  rollout orders them (`backend.rs` `shown_records`). What only the App Server has, such as the prompt of a turn longer
  than the page, goes before the next record both have, else last.
- **A failed turn** (a refusal, a model or connection error) shows its error as a notice before the turn's end, live
  and after a reload. It never marks the agent waiting nor blocks Chat, since the terminal has nothing to answer.
- **Model and effort.** The picker's choice goes over the private App Server. Where input is typed, or when Codex refuses
  the change, the helper walks the TUI's `/model` menu and closes it again if the choice is not there; Codex's "Model
  changed to" line confirms it, and saves it as the default for new chats in the one `config.toml` every chat shares.
  Either way the stored thread trails a switch by up to 20 seconds, so for 30 seconds a read naming another model does
  not replace the confirmed one.
- **Daybreak** (0.167) is a setting of its own, not the model. A model whose only access program is Daybreak
  (`gpt-daybreak-blue-latest`) needs it on, set by `/daybreak`, a plain toggle that also saves the default for new
  chats and answers only on the terminal's screen. A chat can start with it on, so Dispatch never types it: turn it on in
  the terminal.

#### Claude Code

- **Hooks.** An approval-only installation from an older build is incomplete; enable the integration again to install
  the current hooks. Launch discovery does not upgrade it. Disabling hooks returns requests to the native UI without
  approving them.
- **Questions** expire after 180 s; Skip denies them. The card counts down its last minute, from when it reached the
  app, so a card shown again after a reconnect may end sooner. An answer typed into a card that expired stays on its
  receipt to copy.
- **Stop** sends one Escape after verifying the working conversation; it must never open the rewind menu. On an
  idle Claude (a second Stop, or one that lands as the turn ends) it is done and types nothing.
- **Pasted prompts.** Claude Code 2.1.330 records some pastes as `<pasted_content id="…">`, the pasted text,
  `</pasted_content id="…">`. The helper shows each such span as its text (`unpasted`,
  `helper/bin/src/parts/chat/claude.rs`): otherwise the record would not match the message Chat showed when it was
  sent, which would stay beside it.
- **Model and effort.** A new session's transcript names no model before the first reply. Until then the helper reads
  it from Claude's screen (`claude.rs` `startup`): the banner's second row ("Opus 5.5 with high effort · Claude Max",
  "Sonnet 5.5 (1M context) · …"; the effort is there only when it is not the model's default) and the footer's live
  effort ("● high · /effort"), which wins. Only while nothing was sent, and the last reading stays for the first turn.
  A banner that names its model in other words (the test fixture's `dispatch-fixture`) is not read.
  - A switch made in the terminal reaches the transcript only as Claude's own command output ("Set model to …", "Set
    effort level to …", "Kept model as …"), which the helper reads. A model switch without an effort suffix can still
    change the effort silently; only the live footer shows it.
  - In `/model`, `s` applies a choice for the session and Enter saves it as the default, so the helper's menu walk
    never presses Enter on a probe. It takes a row by its name, a unique row named by the id, or a unique non-default
    row describing it (`listed`); a walk that cannot finish sends Escape rather than leaving the menu open.
  - The recommended row is a row of its own, named `Default`, its model only in its description. The Mac picker's
    tracks fold it into the rung it names, and send an effort with every model that has levels, since the walk refuses
    a change that names none. Only Claude's choice is known to last for the session alone, so only its security row
    says "This chat only".
  - The iPhone's New tab and New chat start on Claude's own default; the phone remembers no model or effort
    (`ChatModelMemory` keeps only the last agent and the menus seen).

#### Pi

- **Extension.** Chat needs Dispatch's Pi chat extension where Pi runs, then `/reload`. It installs like the other
  agents' hooks, when the helper connects, whether or not the Mac has Pi, and acts only in a Pi started in a terminal
  Dispatch can show: its own, and any tmux pane (`helper/bin/src/parts/chat/pi.js` `terminals`). Chat
  requires the bundled `extension-v2` event channel; an older extension can be discovered, but chat operations fail
  with an instruction to update it and run `/reload`. There is no polling fallback.
- **Streaming.** The extension tells text and thinking 33 ms at a time (`pi.js` `broadcast`): told alone, each token
  wakes the helper for a whole pass (at about 230 tokens a second, 15% of a core instead of 7%). Everything else goes
  at once, after the text held. So does each answer that carries Pi's state, since that has the text too.
- **Updates.** Connecting replaces an earlier version of the extension. A Pi already running keeps the one it loaded
  until `/reload` or a restart; both kinds work with this helper. A change to `pi.js` adds the digest it had to `OLD`
  (`pi.rs`), so a copy installed without a receipt is still known as Dispatch's.
- **It is optional.** When it cannot be installed, a typed `pi` still starts, Terminal-only, and Settings shows the
  reason on Pi's row. Pi on but not installed on this Mac is installed at the next launch once the login shell runs
  `pi` (`ChatCoordinator.loadLaunches`). Until then, and for any agent whose CLI runs here without its hooks, its row
  under Settings › Features › Chat mode says "not set up on this Mac": the switch is the agent's choice everywhere,
  SSH hosts included. Remote installs resolve `PI_CODING_AGENT_DIR` and touch only Dispatch's extension.
- **Sessions.** Chat follows the current branch of the session tree. `--no-session`, print, and RPC processes don't
  attach. A chat's title is its `/name`, else its first prompt as one line of at most 100 characters, the label Pi's
  own session list shows (`helper/bin/src/parts/chat/pi.rs` `first_prompt`, from the transcript's first 64 KiB).
- **Turns.** Pi marks no turns: a message starts one unless the one before it still runs, that is, its last reply went
  on with a tool call. So a message sent while Pi works joins the running turn, which ends once.
  The rule is written twice, for the transcript (`pi.rs` `Turn`) and for live events (`pi.js` `turnOf`). A bridge from before it is corrected in the helper (`pi.rs` `Turns`). A message sent to a Pi that was killed while it
  worked joins the turn that never ended.
- **Totals.** Its state carries the session's totals as Pi's footer adds them up (every entry, compactions included;
  input and output without cache reads and writes), so the activity details show Pi's tokens and, on a line under
  them, the cost (`Cost $0.042`, `(sub)` through a subscription; `ChatSessionStats`). Other agents' details show no
  price.

#### Antigravity

Google's Antigravity CLI (`agy`), used through its own terminal UI as you run it. Dispatch never starts it headless to
chat (`agy -p`, `agy acp`), never reads its sign-in, and talks to no Google service. Observed with agy 1.5.23, 1.5.30,
1.6.0, 1.6.1, 1.6.2 and 1.6.6; its optional shared server (`agy server`, off by default) is untested.

- **Discovery.** An interactive `agy` (no print mode, no subcommand) is identified by its process and the one
  `~/.gemini/antigravity-cli/presence/<conversation>.lock` it holds open: agy keeps exactly the shown conversation's
  lock open and moves it at once on `/resume` and `/fork`, while its hooks name a conversation only on the next
  message.
  - Before its first message agy has no conversation (a provisional binding: sends work, history is empty); Chat opens
    for it all the same, once agy's prompt shows. While a new agy shows neither its prompt nor a menu Chat can answer
    (its question whether to trust the folder, its sign-in, its onboarding), the helper reports the dialog `startup`
    (`agy/backend.rs` `observe_agy`): the tab stays on its terminal, and the launch cover gives way to it after its 3
    s.
  - agy opens its first conversation with its first message, and also when a command of its own ends: `/model` leaves
    "Exited /model command" in a new conversation with no transcript yet (1.6.1), up to a second before discovery
    names it. A binding made before the first conversation therefore takes whichever conversation its process opens
    first, in discovery and in the check before each key (`chat/backend.rs` `write`, `menus`); refusing it would fail
    the model picker's choice and the message sent right after it.
- **Name.** A chat's title is agy's own name for the conversation, read with discovery from
  `~/.gemini/antigravity-cli/annotations/<conversation>.pbtxt`: agy writes one after the first reply, and `/rename` sets
  it. Its terminal's title has the name too, but not always (1.6.2). Until agy has one, the title is the conversation's
  first message, only when the page read reaches the start of the transcript.
- **Hooks.** The hook named `dispatch` only reports sessions: agy lets a `PreToolUse` hook deny a tool but never
  approve one (an `allow` still shows agy's own menu), so Dispatch decides nothing through hooks.
- **Transcript.** `brain/<conversation>/.system_generated/logs/transcript_full.jsonl`, the file the hooks name
  (`transcript.jsonl` beside it holds tool arguments as JSON strings). A reply is written only once it is complete, so
  Chat shows the turn as working (from agy's footer, `esc to cancel`) and then the whole reply. User messages lose
  agy's `<USER_REQUEST>`, `<ADDITIONAL_METADATA>` and `<USER_SETTINGS_CHANGE>` wrappers. Tool calls carry no id and
  take the results that follow them in order. `/rewind` only appends: later steps reuse the rewound step numbers,
  which replace the shown turns from there. A `/fork`'s file starts at the fork, its earlier turns staying in the
  parent's file; Chat watches for it before the first message creates it.
  - What agy does by itself after a turn's reply (a background task or a subagent reported) has no message of its own:
    it is a turn of its own, opened by a notice of the report in the words of Claude's (`agy/transcript.rs` `report`),
    so the turn that was over stays folded. A page that starts inside a turn looks back for it, as Claude's.
  - A message steered into a running turn joins it, as Pi's: the turn's last reply went on with a tool call, and nothing
    stopped it since (agy writes Escape or a refused tool as a canceled or failed step, a steer as the message alone).
    Sent while a reply streams, agy finishes the reply first, so the message is the next turn. One sent to an agy that
    was killed while it worked joins the turn that never ended.
- **Tools.** agy's tools have names and argument keys of their own (`read_file` with `Path`, `edit_file` with `Target`
  and `Replacement` or `Edits`, `write_file`, `search_web`, `invoke_subagent`, `update_steps`, `manage_task`,
  `schedule`, `run_workflow`; 1.6.1 with a Gemini API key), and its binary still carries an older set (`view_file`,
  `replace_file_content`, `write_to_file`, `grep_search`, `list_dir`), so both are read (`agy/tools.rs`). Those that
  do what another agent's native tool does show as that tool does: a read, an edit or a written file as a patch with
  its diff (agy replaces every occurrence of the target), a web search, a subagent. `update_steps`, agy's checklist
  (each call the whole list), is a Steps row naming the steps under way and how many are done. The rest get a name of
  their own ("List tasks", "Schedule", "Workflow"); a tool unknown here keeps its name spelled as words, with its
  arguments as JSON. The transcript does not say where agy runs, so a file's row names the file alone; the diff keeps
  the whole path.
- **Input.** Messages are pasted into agy's prompt and sent with Return once the prompt shows them; text already in
  its prompt refuses the send (`terminal_draft`).
  - agy's own hint in an empty prompt is no text of yours: after shift+tab, "Plan mode: research & plan only
    (shift+tab to cycle)". The screen's text does not say it is gray. An idle agy shows `? for shortcuts` only under an
    empty prompt; while a turn runs the footer stays beside typed text, so the hint is told by its words
    (`agy/screen.rs` `hint`).
  - agy shows a large paste (more than 15 lines, or one line of more than 1000 characters) as `[Pasted text #1 +16
    lines]` or `[Pasted text #1 1001 chars]` and sends the text itself: that placeholder alone, with the message's own
    size, counts as the prompt showing it.
  - While a turn runs, Return queues the message in agy's own queue and Steer sends it with `alt+m` (agy's "send
    immediately"). A long shell command makes agy end its turn early and start another by itself once the command
    finishes; a queued message sent between the two finds no prompt, which the helper refuses as `not_ready` (as it
    does while agy waits for an answer in Terminal): it stays queued, unpaused ("Waiting for Antigravity's prompt…"),
    and goes once the prompt is back, a second later at the soonest.
  - Stop is Escape. agy's approval menus (a command, a file creation or edit) and its `ask_question` menus are native
    prompts: an approval's choices reach Chat as allow, deny, then agy's other rows ("always allow …"), and an answer
    moves agy's highlight and presses Return. Each new prompt gets its own decision ID, even for a repeated command,
    and before each key the helper checks that the request and options still match the card.
  - Side conversations and the native queue are unavailable.
- **Background tasks.** A command still running after its `WaitMsBeforeAsync` becomes a background task (1.6.1): agy
  ends the turn, draws the task's row under its prompt (`● [hh:mm:ss] <command> running`, in a panel sharing the
  prompt's bottom rule), counts it in the footer (`1 task(s) · /tasks`), and starts a turn by itself once it finishes.
  Chat finds the prompt above that panel, so sends and queued messages work while tasks run, and shows the running
  tasks as background shells, as Claude Code's: those the transcript started (the command's result: "running as a
  background task with task id …") and has not said ended, as many of them as the footer counts.
  - The transcript says a task ended three ways: `Task id "…" finished with result` at once when it ends by itself
    (whatever its exit code); `Task "…" cancelled.` as the result of the agent's own `manage_task` kill; and `Task id
    "…" was canceled with result`, written only with the next turn's steps, also for a task killed in `/tasks`. A task
    that died with an earlier agy process is never reported.
  - So the screen decides (`agy.rs` `running`): when the footer counts fewer tasks than the transcript lists, the
    shells are those the panel names by their start time (`[04:29:44]`, the transcript's `Created At` in agy's local
    time), else by command, then older ones up to the count (agy lists its newest four, `↓ 3 more` under them).
  - Chat cannot stop a task; `/tasks` in Terminal can.
- **Model picker.** Chat reads the running CLI's `/model` menu, including scrolled rows and each model's effort
  choices, and dismisses previews with Escape. Selecting waits for the prompt to return and the footer to confirm
  both. The footer's right side is read from its end (the effort is its last part when that is one lowercase word, the
  model the part before it); status agy shows after them is skipped first: a count, a slash command, a flag or a key
  hint (1.6.1's `1 task(s) · /tasks`, `⚑ 1 needs you · alt+[ agents`). An existing terminal draft stays intact.

#### Grok Build

xAI's Grok Build (`grok`), used through its own terminal UI as you run it. Dispatch never starts it headless to chat
(`grok -p`, `grok agent`), never reads its sign-in, and talks to no xAI service. xAI ships two lines of it, and both work:

- **2.0**, the unified build (`x.ai/cli/unified/install.sh`, which the app shows): Grok's terminal over Cursor's agent.
  `grok --version` ends in `[unified]`. Observed with 2.0.31.
- **1.x**, the earlier one, still updated (`x.ai/cli/install.sh`). Observed with 1.0.122.

The screen is nearly the same; where the conversation is kept is not ([below](#grok-20)). What follows is true of both
unless it says otherwise. Both were run on macOS and on Linux (ARM64), full screen and in the
[minimal mode](#groks-minimal-mode). The leader mode (`--leader`) is untested.

- **Discovery.** An interactive `grok` is found by its process: its installer makes `grok` a link, so the process is
  named for the file behind it (`grok-macos-aarch64`, cut to 16 characters). Which conversations it has open is in
  `~/.grok/active_sessions.json` (`$GROK_HOME`): rows with the process's id and its start time (`pid_start`:
  microseconds since 1970 on a Mac, the kernel's clock ticks since the system started on Linux), written before the
  first message. A crash leaves rows behind, so a row counts only for a process with both. Before Grok is past its own
  questions (trust this folder, sign in) it has no row, and there is no chat.
- **One process, several conversations.** `/new`, `/fork` and `/resume` keep the earlier ones open, all listed, and nothing
  on disk says which is shown: `/resume` of an open one changes neither the list nor the header. With one open it is that
  one; with several, the one the screen proves (`grok/screen.rs` `shown`), else the one shown last:
  - a new or forked one names its id (`Session <id>, use /dashboard …`) until it has a message of its own;
  - one opened from the dashboard has its name in the first row, beside its place (`‹ 2/3 ›`);
  - the newest message typed is on screen however long its answer is, as Grok keeps it at the top.
  - Two that fit prove nothing: a fork and its parent until either gets a message, two of one name. **Chat types nothing
    then** (`not_ready`: a queued message waits), nor while you have scrolled back. Each key also checks that the list is
    still the one the conversation was read from.
- **Hooks.** None are installed: a Grok hook can deny a tool but not approve one. Grok runs the hooks of Claude Code's
  `settings.json` as well, where Dispatch's do nothing (`GROK_HOOK_EVENT`, `cli.rs` `hook`).
- **Transcript.** `sessions/<folder, percent-encoded>/<conversation>/updates.jsonl`; a folder whose name would be too long
  has another, found by looking through `sessions`. A reply is written only once it is whole, so Chat shows the turn as
  working (from the screen) and then the reply.
  - Each message opens a turn that `turn_completed` ends. What Grok does by itself once a background command or a subagent
    ends is a turn too (`syntheticPrompt`), opened by a notice in the words of Claude's. A message Grok took into a running
    turn (`interjection`) stays in that turn, as it was typed (`displayText`).
  - `/rewind` only appends a marker; what it took back is dropped. A page of older history read before the marker still
    shows it.
  - `todo_write` may name only the steps that changed; the `plan` record after it is the list shown.
  - Background commands and subagents come from the transcript alone. Those started before the process did are dropped: a
    process that ended never reports them. A subagent is a conversation of its own: its task is in the parent's transcript,
    the tokens it has are the last `totalTokens` of its own, read as discovery looks at the process.
  - The context figure is the first row's (`1.3k / 200k`): only the screen has the model's window. Where the row has no room
    for it, the transcript's `totalTokens` shows without one.
- **Input.** Messages are pasted into the prompt and sent with Return once it shows them; text already there refuses the
  send (`terminal_draft`). Several lines show as `[Pasted: 30 lines]`, which counts when the number is the message's, and a
  long line scrolls in its box, which counts when what shows is part of it.
  - After each turn Grok suggests a next message in its empty prompt (`[ui] prompt_suggestions`, on by default). It is
    drawn in italics from the cursor on, before the box's edge, as typed text never is, so the helper (`native.rs`
    `suggestion`) and the Mac app (`cursorSuggestion`) read the prompt without it: it is no draft, and Return sends only
    what was typed. Chat does not show the suggestion.
  - A status line of your own (`[ui.status_line]`, up to five rows between the prompt and the hints) is allowed for.
  - Text that begins with `/` is a command to Grok however many lines it has, a space before it included, so a message goes
    in a code fence, as Claude's. A pasted `!` is literal.
  - Return while a turn runs queues the message in Grok's own queue. Steer follows Grok's own setting, `[ui]
    follow_up_behavior`, also **Follow-up behavior** in its `/settings`, which Dispatch never changes:
    - `queue`, the default: Steer presses Return again, Grok's "send now" (`Queued · Enter to send now`). **That ends the
      running turn**, puts a command it was running in the background, and takes the message next.
    - `steer`: Grok takes the message into the turn at its next step. The hint is missing then, and Chat presses nothing
      more.
  - Stop is Ctrl+C, and Escape stops nothing. In an idle prompt Ctrl+C is the first half of quitting, with text in the
    prompt it clears that, and on a question it only declines the question, so Chat presses it only where a turn runs, and
    again after a question.
  - The dashboard's box looks like the prompt's and starts a new agent. Chat knows the dashboard by its `+ New Agent` row
    and types nothing there.
- **Approvals and questions** are read from the card on screen. Rows are numbered from 2 and the last has no number, so a
  choice moves the selection, checks it and presses Return; text pasted while a card is open is lost, and a Return then
  takes the selected row.
  - An approval's answers reach Chat as allow once, deny, then the card's other rows. Of those the apps draw one that allows
    for the session and "don't ask again for anything"; the rest ("Never allow: …") are for Terminal.
  - **Don't ask again…** turns on Grok's always-approve mode, which Grok saves (`[ui] permission_mode` in
    `~/.grok/config.toml`): new sessions start in it. The helper names that row `always-approve`, and the card asks once
    more before it sends it (`AlwaysApprove`). The Watch does not offer it.
  - While the mode is on, the chat's state says so (`mode`, from the prompt's lower edge), and both apps show a line that
    Grok runs everything without asking. `/always-approve` turns it off, for new sessions too.
  - A question takes one choice, several, or your own words. Several questions come one card after the other.
- **Plans.** When Grok has written a plan (`exit_plan_mode`), its review covers the screen, with a box under it that looks
  like the prompt but sends its text as what to change. Chat types no message there (`grok/plan.rs`), and shows:
  - the plan as a message of Grok's, from the edits of `plan.md` in the transcript (none when the page begins after the file
    was written: it is in Terminal);
  - a question: **Build it** (`a`), **Drop the plan** (`q`; Skip too), or your own words on what to change (`s`), after which
    Grok plans again. The letters count only while the plan has the keys, so Chat presses Tab first where the box has them,
    and each letter once. Text or a comment you began in Terminal stays, and the answer is refused.
  - Stop drops the plan, then stops the turn: no key stops it there.
- **Goals.** `goal_updated` in the transcript says where `/goal` stands, for the goal strip both apps have: every kind of
  pause is "paused", and the time and tokens are Grok's. Each round of the work is a turn opened by the notice "Working on
  the goal: …".
  - Grok keeps commands until its turn ends, a goal's `pause` and `clear` too, which could be an hour. So while the first
    row shows the goal at work, Chat presses Ctrl+C first, which pauses the goal, and then types the command if it is still
    needed. A turn that is not the goal's is never stopped for it.
  - Grok has no editor for a goal: a changed objective on the phone is a new `/goal`, which replaces it.
- **Plan limits** are `grok usage --json`, as Antigravity's. Only the session's own account answers: with an API key or a
  team's plan there is nothing to show, and a Grok that cannot tell (1.0.122 without its background service) says so. Not
  tried with a real account: the report is read as Grok's own guide describes it.
- **Model picker.** Chat types `/model ` to read the list and `/model <name> ` for that model's efforts, and clears the
  prompt again: reading chooses nothing. Choosing types the whole command, and Grok makes it its default, as from Terminal.
  A model that asks for its context window first lists no efforts here, and gets its own default.
- Unavailable: side conversations.

##### Grok 2.0

- **Its program** is `agent-host-<version>-<system>-<processor>`; `grok` is a link to it. `active_sessions.json` is 1.x's.
- **Its conversation** is a database, `~/.grok/agent-host/sessions/<conversation>/session.sqlite`, which Grok has open. There
  is no transcript file. The helper reads it as it stands, its write-ahead log included (`grok/store.rs`: no lock, no write,
  no shared memory; every record is checked against the hash that names it, and a read the writer overtook is made again),
  and makes of it the log 1.x would have written (`grok/unified.rs`). Everything after that is 1.x's: pages, live updates,
  `transcript.rs`. That log only grows while the conversation does; `/rewind` makes another.
  - The records have no published schema: their fields are listed in `unified.rs` as observed. What an update of Grok changes
    shows as missing text or "Tool" rows, never as wrong bytes. Run `test/chat-torture.py grok-unified` on a new version.
  - After a compaction the tools' own records stand in for the inputs the model's messages lost, for the common tools.
  - A command left running is shown until Grok reports its end; one killed in Terminal is not reported.
- **Plans:** a turn ends with its plan, and building it is a turn of its own ("Building the plan"). Words on what to change
  are a message of theirs, and the review comes back with the plan that stands.
- **Goals:** whether one is paused is only on the screen (the hint `/goal pause` or `/goal resume`). Grok 2.0 cannot clear a
  goal, so Stop on the strip says so instead of typing a command that does nothing.
- **Steer:** as 1.x. A message taken into the turn is a record of its own there, shown in the turn it joined.
- **Subagents** are named by the call that started them; `agent-host/data.sqlite` says which conversation is whose.

##### Grok's minimal mode

`--minimal`, `/minimal` or `[ui] screen_mode = "minimal"` (1.x and 2.0) has Grok draw no boxes and leave the conversation in
the terminal's own scrollback. `/minimal` and `/fullscreen` switch in the middle of one, and Chat goes on in either. (What
Grok calls inline, its choice in tmux's control mode, looks as the full screen does.) `grok/minimal.rs` reads it:

- **The prompt** is a bare `❯` that any reply could hold too, so it counts only between the two rows that are always Grok's: its
  status above (`minimal · /help`, a spinner, `◉ 1 command still running`) and the facts below (`Fixture One · 180 / 200k (0%) ·
  ctrl+o transcript`), or the list a command opens. Those two rows also say whether a turn runs, whether messages wait, the
  model, the mode and the context.
- **Cards** are the full screen's without hints. A plan's review is two rows of letters, and one more for what to change.
- **What the screen does not say:** whether the running turn is a goal's is taken from the conversation (to pause it at
  once), and whether 2.0 paused a goal from the line Grok prints.
- **Steer in 1.x** is one Return. Its minimal mode says `1 queued` whether the message waits for the turn's end or is about to
  be taken into it, where a second Return would end the turn; the setting that decides is in `config.toml`, which Dispatch
  never reads ([security](security.md#agent-chat)). So with Grok's default the message goes when the turn ends. 2.0 tells the
  two apart, and Steer is as in the full screen.
- **Several conversations** share one scrollback, and the last one in it is the one shown. Once its newest message has
  scrolled off the screen, Chat goes by the one shown last, and types nothing where that is not proven.
- There is no dashboard.

### Attachments

Images and files attached in Chat are read by the app and uploaded to the helper on the agent's host, which keeps a
private copy; the message names that copy, so the agent never opens the user's original and an SSH host gets the
bytes. Commands and side conversations take no attachments. What is stripped, where copies are kept and for how long:
[security](security.md#agent-chat).

- **The text fallback:** the message text, an empty line, and one path per line (only the paths without text). The
  agent reads them with its own tools. Every non-image file goes this way, and images for Claude Code, Pi and
  Antigravity. A text that starts like a command is fenced for Claude Code and the Codex TUI as always; the path lines
  follow the fence, and paths alone are never fenced (both agents take `/a/b` as a message).
- **Claude Code** 2.1.352 turns an image path line in that paste into `[Image #n]` before the text and sends the image
  itself (`.png`, `.jpg`, `.jpeg`, `.gif` or `.webp`). Its transcript keeps only the image data; the path is in a
  hidden `[Image: source: …]` record of the same prompt after it, a block per image. History takes the stored paths from
  there (`claude.rs` `located`), so any device can read the host's copy. A message sent mid-turn has no such record: the
  sending Mac keeps its composer thumbnail, other devices show a placeholder. Claude also drops the empty line before
  the path lines, so after a native image the stored path lines are taken as attachments without it (`attachments.rs`
  `split`).
- **Codex:** the main TUI gets each image path pasted on its own (Codex 0.163 shows `[Image #n]`; a path with spaces
  is single-quoted, since a raw one stays text), then the text and Return. Native input (side threads, the native
  queue, a queued steer) carries `localImage` items. Rollouts keep the paths, so history names them directly.
- **Pi** opens the stored copy with its read tool, which reads images; pasting a path into Pi's own editor does not
  attach it.
- **History** shows the text as typed and the attachments as thumbnails or file chips: placeholders, and paths under
  the host's attachments folder before the text or as lines after it, are removed from the text. Only an app that
  asked for attachments gets this. On another device the thumbnails come from the host's copy while it lasts; after
  that a placeholder.
