# Security and privacy

Dispatch is a macOS terminal. It runs with your user account's full permissions: there is no App Sandbox. Anything a
terminal program can do, Dispatch and its helpers can do too. This page lists everything Dispatch reads, writes, runs,
connects to or stores beyond drawing a terminal, on your Mac, on SSH hosts and on the iPhone and Watch. Defaults are
given in parentheses. Dispatch for iPhone has [its own section](#dispatch-for-iphone).

## Summary

- **No telemetry, analytics or crash reporting.** Mac update checks and downloads are opt-in. The other downloads are
  dictation models (Whisper or Parakeet), when you ask for them; Apple dictation can also ask the system to download a
  language model.
- **Agent hooks follow your choices.** A fresh install asks whether you will use agents on this Mac, then sets up the
  installed CLIs you approved. Unanswered is no: nothing edits an agent's config on this Mac until you say Yes there,
  **Install** it in Settings › Hosts › This Mac, or confirm **Restore All Defaults**, each naming the files. SSH hooks
  follow each connection's grant.
- **SSH hosts can get a helper** that, once granted, runs remote terminals, reads processes, metrics, readable files and
  transcripts, and edits agent config. Any process running as your remote user can use it too.
- **Programs running as you are inside the boundary.** Any process of your user, on the Mac or (as your remote user) on
  a host, can reach Dispatch's helpers, sockets, tokens and files as you can. The checks on this page keep out other
  accounts, hosts and what terminals show, not your own programs.
- **Unsafe pastes ask first by default** on Mac and phone. Programs on the Mac can replace clipboard text by
  default, never read it. Saved values still apply, including those saved under earlier defaults.
- **Local builds are ad-hoc signed.** The [release pipeline](releasing.md) signs Mac distributions with Developer ID and
  notarizes the app and DMG.

## Network

Dispatch and its helpers make only these outbound connections:

- the system `ssh`, for hosts you connect to;
- UDP to a host you turned the [UDP transport](#udp-transport) on for;
- mosh's UDP protocol to a host, for a `mosh` you type ([Typed mosh](#typed-mosh));
- an optional `ws://` WebSocket to a local Codex app-server, on a loopback address of the machine Codex runs on;
- [dictation model downloads](#dictation) you start in Settings (Hugging Face); Apple dictation can also request a
  system-managed language model;
- opt-in Mac update checks and downloads from GitHub.

Every other channel is a Unix socket, a pipe or a file on the same machine. Dispatch makes no model API calls: agents,
including side conversations, talk to their own providers with their own credentials.

**Codex WebSocket.** It is used only when you launched Codex with `--remote ws://` on a loopback address; the helper on
that machine connects directly, without a proxy, and follows no redirect. If `--remote-auth-token-env` is set, Dispatch
does not connect at all, because it never guesses credentials.

**Mac updates.**

- No request is made until the first-launch setup sheet is answered: it offers updates checked, and Let's roll! saves
  the choice; Not Now saves nothing. Settings › General changes it later.
- On, Dispatch checks the Homebrew cask daily and downloads newer releases, and reads a newer release's notes from
  GitHub's API (one release, no credentials). The hosts are `raw.githubusercontent.com` for the cask, `github.com`,
  `api.github.com`, and GitHub's download hosts (`*.githubusercontent.com`).
- Dispatch › Check for Updates… checks once and downloads what it finds; it does not opt in. A copy that cannot update
  itself only says that a newer version is out.
- Requests use ephemeral HTTPS sessions without cookies or stored credentials, and send no telemetry.
- Before replacement, Dispatch checks the DMG's SHA-256, app version, macOS compatibility, architecture, trusted
  Developer ID team and bundle, nested signatures and Gatekeeper assessment. Gatekeeper may contact Apple.
- Installing requires an explicit restart through the normal quit confirmation. Turning updates off cancels the daily
  check's work and discards an update it staged. See [releasing](releasing.md#mac-automatic-updates), including
  signing-account transitions.

## Network boundary of spawned programs

Dispatch does not restrict the network access of anything it starts. The list above is what Dispatch itself connects to.
It is not a policy for the programs that run in it, and the app cannot promise that only approved destinations are
reached.

- **Unrestricted:** every program in a terminal (shells, `ssh` with its `ProxyCommand` and `ProxyJump`, agents, MCP
  servers they start, build tools) and everything those start; side conversations (`/btw` has no shell, network tools or
  MCP servers, but its agent still talks to its provider); the private `codex app-server` and the model catalog's
  server; and processes started outside the terminal's process tree (launchd jobs, `open`, running daemons). They run as
  your user with the network your account has, on the Mac and on each SSH host.
- **Destinations are theirs:** providers, proxies, MCP servers and credential helpers come from each program's own
  configuration and environment. Dispatch reads some of them only to start a side conversation on the same provider
  ([Side conversations](#side-conversations)). It neither lists them before a launch nor checks where a program
  connects, and DNS or a redirect can change where a connection goes.
- **Through this Mac's sockets:** a program can reach the network through another process's local Unix socket, such as
  an SSH ControlMaster (Dispatch's are under `~/.dispatch/run/`), an agent's app-server or a local proxy. Any
  containment of terminal children would have to treat those sockets as network routes.
- **On SSH hosts** the helper itself sends only the UDP transport's traffic and the loopback Codex WebSocket. Otherwise
  it reaches the network only through programs it runs as you (`git` without fetches, `gpg` or `ssh-keygen` for
  `verify-commit`, tmux, agents, `mosh-server`).
- **Stopping it:** quit the program or close its tab (detached tmux sessions keep running on their server),
  stop an agent's turn from Chat, end a side conversation, turn Chat off for an SSH host, disconnect the host, or quit
  Dispatch (local shells end, server-side sessions do not). Revoking a credential or blocking a destination is done
  outside Dispatch.

## Local shells

**Wrappers.** In every local terminal, `ssh`, `mosh`, `tmux`, `codex`, `pi`, `agy` and `grok` go through Dispatch's
helper first. `claude` is wrapped only on SSH hosts.

- The wrappers are shell functions, defined only when you have no function or alias with that name. In bash they are
  exported, so bash scripts started from the terminal use them too.
- Dispatch never edits your rc files. It points `ZDOTDIR` (zsh) or `ENV` (bash) at private startup files, which source
  your real ones and then add the functions, and adds a private folder to `XDG_DATA_DIRS` (fish), whose autoload files
  fish reads only when nothing in your configuration defines that name.
- When Settings names a shell command of its own, a private folder of the same wrappers, as small scripts, comes first
  in its `PATH`.
- A new terminal's shell starts after `login(1)`, as in Terminal, which updates the account's login records.

What each wrapper does:

- `ssh`: an interactive `ssh` may start the [SSH integration](#ssh-integration). Anything else runs the real `ssh`
  unchanged.
- `mosh`: see [Typed mosh](#typed-mosh).
- `codex`: for supported TUI invocations, the helper starts a private `codex app-server` on
  `~/.dispatch/run/codex-<random>/control.sock` (folder 0700), runs the TUI against it with your full environment, and
  stops it when the TUI exits. Other TUI invocations and failed starts use `--no-daemon`, which avoids your shared
  background server and its saved feature settings. Remote connections and service commands run unchanged.
- `codex`, `agy` (and `claude` on a host): an interactive start first asks the terminal's helper to check that agent's
  hooks. When no helper answers, the program runs without Dispatch.
- `tmux` hands sessions to the native integration, and passes the wrappers on to the shells of a server started
  this way.

**Environment.** Programs started from a local terminal inherit these variables:

- `DISPATCH_EXECUTABLE` and `DISPATCH_HELPER_EXECUTABLE`: the app and its helper. `DISPATCH_TRANSPORT`, when it was set
  for Dispatch.
- `DISPATCH_SSH_HELPER`, `DISPATCH_SSH_STARTUP` and `DISPATCH_SSH_ZDOTDIR`: the helper, the private startup folder and
  your own `ZDOTDIR` (bash: `DISPATCH_SSH_BASH_*`).
- `DISPATCH_HELPER_ENDPOINT` and `DISPATCH_HELPER_CAPABILITY`: the terminal's hook socket and its random token.

Any process running as you can read these values, but the token is not enough to impersonate an agent
([Hook receiver](#hook-receiver)).

**Run folders and temporary files.** Folders under `~/.dispatch/run/` are 0700 and yours. They go when the helper or
login that made them ends; a crash's leftovers are removed when a later helper starts.

| Path | Purpose |
| --- | --- |
| `~/.dispatch/run/native-<pid>-<n>/` | A running helper: its lock, hook sockets (`h<token>`), the `hooks` record that says which agents it serves, private startup files and wrappers |
| `~/.dispatch/run/typing.lock` | An empty file, 0600, that stays: your devices' helpers lock a byte of it while one types into an agent in tmux, so that two messages do not join |
| `~/.dispatch/run/<pid>/` | A typed `ssh` or `mosh`: its socket (`ssh.sock`), its ControlMaster (`master`) and, while it logs in, the SendEnv file. A reconnect's master and askpass are in `replace-<n>/` of the app's helper; a mosh view's socket is `mosh-<n>.sock` |
| `~/.dispatch/run/codex-<random>/` | The private Codex app-server's socket |
| `/tmp/dispatch-socket-<random>/` | A link (folder 0700) to a socket's folder when its path is too long for macOS; removed once used |
| `/tmp/dispatch-pi-<uid>/` | Sockets of Dispatch's Pi extension (0600, token required) |
| `$TMPDIR/dispatch-*` | Copies in progress: drops, downloads, drags to Finder, a playing video, packed archives and update downloads ([Files](#files-and-guarded-folders)) |

## Terminal content, clipboard, and links

**Clipboard.**

- Programs cannot read your clipboard: OSC 52 and kitty clipboard reads are refused.
- Programs can write to your clipboard without asking only while **Programs can copy** (Settings › General › Security)
  is on (the default). This covers OSC 52, the kitty clipboard protocol and tmux paste buffers up to 8 MiB.
- What a program writes stays on this Mac (`currentHostOnly`, so no Universal Clipboard) and is marked
  `org.nspasteboard.ConcealedType`, so clipboard managers that honor it do not keep it. Text you copy yourself is not
  marked.
- The setting applies to every tab alike: a local program relaying a remote one cannot be told apart from a local one.

**Keystrokes.** While **Secure keyboard entry** (Settings › General › Security, off for new installs) is on and Dispatch
is the active app, macOS secure event input keeps your keystrokes, passwords included, from other apps' event taps. It
is released as soon as another app becomes active. Meanwhile macOS also withholds other apps' Option-only global
hotkeys. With the setting off, it engages only while the focused terminal's tty on this Mac waits for a password
(canonical mode with echo off: `sudo`, `ssh`'s own prompt). A prompt on an SSH host, or in a tmux pane run in an
ordinary terminal, has no such local state and is not protected.

**Paste.** A paste is unsafe when it has carriage returns or newlines outside bracketed paste, or an embedded
end-of-paste sequence. **Automatically approve unsafe pastes** is off by default (Mac Settings › General › Security;
on the phone **Ask before unsafe pastes**, Settings › Privacy & data, is on): such a paste asks, and cancelling sends nothing. Ordinary bracketed multiline pastes need no
confirmation. On the phone, a pending confirmation belongs to its terminal and is discarded if that terminal detached or
was replaced. Text typed by an app action, such as a quoted file drop, follows that action's own checks.

**Links.**

- A terminal opens nothing a program wrote by itself: Cmd-click and OSC 8 hyperlinks (a target behind text a program
  chose) open nothing in a live terminal tab. The right-click menu offers Open Link and Copy Link for an `http(s)` URL
  under the pointer.
- Saved output, shown without a running terminal, opens an OSC 8 link only after a confirmation that shows the target,
  and only an `http(s)` URL with a host.
- In chat, links open only if they are `http(s)` with a host and no embedded credentials. File citations open in an
  in-app preview (regular UTF-8 files up to 2 MB, symlinks followed). Every other link is removed. Chat loads no remote
  images.

**Kitty graphics.** Off by default (Settings › General › Security). On, programs can display images sent inline in the
terminal's output. The terminal never reads a file or shared-memory object a program names, in a local tab or a remote
one. Images are capped at 64 MiB per screen, 1,024 images and placements, and 10,000 pixels a side.

**Notifications and the bell.** OSC 9 and OSC 777 are parsed and dropped; they never become desktop notifications. The
bell never notifies or bounces the Dock.

**Replies to terminal queries.**

- Dispatch identifies itself as `ghostty <version>` (XTVERSION), sets `TERM_PROGRAM=ghostty`, and answers size, color,
  terminfo-capability and mode queries.
- The answerback (ENQ) is empty, and title reports are ignored.
- Program status queries (OSC 7501 `?`) are answered with the states and kinds Dispatch accepts, nothing about the
  screen.
- Screen checksums (DECRQCRA, XTCHECKSUM) are never answered, because a program could read the screen back one cell at a
  time.

**Screen reading.**

- The helper that runs or follows a terminal keeps its screen and scrollback in memory, on the machine the terminal runs
  on. For a tmux pane it reads them from tmux (`capture-pane`, control mode).
- To detect agents' prompts, menus and state, Chat reads the visible screen of panes that run an agent (at most 64 KB)
  from that copy. It is not written to disk. The app sends no screen text to a helper.
- An app receives the screens of the terminals it opened. One it does not show still sends changes, less often: at most
  once a second for 5 minutes, every 10 s until 15, every minute until an hour, then every 5 minutes. Showing it again
  brings the newest screen at once.
- With any helper grant, Stats only included, a host's helper runs the login's shell, so it holds that session's screen
  and passes on what you type. It never gets what the tab showed before the session: the Mac sends those rows as blanks
  and draws its own text over them (`PaneBackend.overlay`).

## Agent chat

Chat attaches to Codex, Claude Code, Pi, Antigravity (`agy`) and Grok Build (`grok`) sessions that are already running in a terminal. The
helper on the agent's machine does the work described here; the app shows it.

**Discovery.** Every 0.35 s, the helper inspects the foreground process group of each terminal:

- It only looks at processes owned by you. It reads each one's path, full argument list and working directory.
- To find agents' folders it reads only `HOME`, `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `PI_CODING_AGENT_DIR` and `GROK_HOME`
  from their environment. Side conversations and Antigravity's limits read other named variables, listed below.
- For Codex, it lists the process's open files to find the session transcript and reads that file's first line. It runs
  `codex --version` once per executable.
- A Codex TUI that holds no transcript (it runs on Codex's managed daemon, [integrations](integrations.md#per-agent)) is
  followed to the server on its own `$CODEX_HOME` control socket, only when that socket's peer process is yours and is
  Codex's app server. The helper asks it which conversations it has loaded and takes only one made in the TUI's folder
  since the TUI started, and none while that is ambiguous.
- It reads agents' registration files only if they are owned by you and not readable by anyone else: Claude's
  `~/.claude/sessions/<pid>.json` and Pi's `~/.pi/agent/dispatch/sessions/<pid>.json`.
- For Antigravity, it identifies the conversation from the process's open `presence/<conversation>.lock` file under
  `~/.gemini/antigravity-cli`. There it reads the conversation's name from `annotations/<conversation>.pbtxt`, and reads
  and watches `brain/<conversation>/.system_generated/logs/transcript_full.jsonl`. It checks the process and
  conversation again before sending input. Dispatch never reads agy's sign-in credentials or contacts Google; the CLI
  handles model requests.
- For Grok, it reads the list of open conversations Grok keeps (`active_sessions.json` in `$GROK_HOME`, default
  `~/.grok`) and takes only the rows with the running process's own id and start time. In those conversations' folders
  under `sessions/` it reads `summary.json` (the name) and reads and watches `updates.jsonl` (the transcript). While a
  subagent of one runs, it reads the last 64 KB of that subagent's own `updates.jsonl`, found by its id, only if that is a
  UUID, and keeps one token count. Grok 2.0 keeps a conversation in `agent-host/sessions/<id>/` instead: there it reads
  `meta.json` (the name) and `session.sqlite` with its log (read-only, without a lock, never written), and looks a running
  subagent's conversation up in `agent-host/data.sqlite`. It reads the list again before each key it types. It never reads `auth.json` or `config.toml`, and contacts neither xAI nor Grok's
  services; the CLI handles model requests.

**Transcripts.** The helper reads the agent's conversation file, newest pages first and older pages on demand. For a
list of conversations it reads only the end of each Claude and Codex transcript (its last 256 KB, more only until it
finds the agent's last answer, at most 4 MB) and keeps the resulting row in memory. While a client shows that list, the
helper also watches the listed agents' transcripts and state files and reads new lines as they come. A line or settings
file nested deeper than 512 levels is refused, not read. Transcript text is kept in memory only, except that with **On
launch** set to Reopen spaces and history a normal quit saves what each chat had loaded
([Data stored on your Mac](#data-stored-on-your-mac)); nothing is fetched for that.

**Subagents.** While a Claude Code subagent runs and an app shows its chat, the helper reads two of Claude's files for it, in
the folder beside the session's verified transcript, never a path the hook names: `agent-<id>.meta.json` (only the task's
`description` and the id of the call that started it) and the end of `agent-<id>.jsonl` (at most 4 MB; only a token count
is kept). An agent id with anything but letters, digits, `-` and `_` is never made into a path.

**Recent projects.** When an app asks which folders the host's agents worked in (New space, New chat), the helper reads the
first lines of at most 400 conversations of each agent, and for Grok their `summary.json` or `meta.json`, and keeps only the folder, the
agent and the file's time.

### Agent limits

The Mac's activity popover and the phone's unfolded working row can show your Claude, ChatGPT or Grok plan's or your
Antigravity quota's usage windows. Nothing happens until you press Show Limits there (remembered on that device, for
each agent). After that it happens only when you open the popover or unfold the row, at most once a minute per helper
and agent on the Mac and every 10 minutes per host and agent on the phone. A reading stays in memory. Dispatch never
reads the agents' credentials and makes no network request of its own.

- **Codex:** the helper sends `account/rateLimits/read` to the session's App Server, and Codex asks OpenAI with its own
  login. Only each window's percent, length and reset time are kept; the account id, plan and credits are dropped. Where
  the App Server cannot answer, the helper reads the last MiB of that session's rollout for the same fields, and writes
  nothing.
- **Antigravity:** the helper runs `agy usage --json` (no conversation, no model request) with the session's own
  executable, HOME and proxy variables, and none of its other variables, such as a `GEMINI_API_KEY`. agy asks Google
  with its own sign-in and writes its own log. Only each window's group name, length, share and reset are kept. One run
  at a time, stopped after 20 s.
- **Grok:** the helper runs `grok usage --json` the same way, with the session's own `GROK_HOME` too and without an
  `XAI_API_KEY`. Grok asks xAI with its own sign-in, and may use its own background service for it. Only the period, the
  share used and the reset are kept; the plan's name and its pay-as-you-go amounts are dropped.
- **Claude:** Claude Code gives these numbers only to its status line command. So the helper adds a `statusLine` that
  runs the installed hook command to `.claude/settings.local.json` in the session's own folder (creating the file, 0600,
  and the folder if missing), waits up to 5 seconds for that session's run, keeps only `rate_limits` from its JSON, and
  puts the file back byte for byte, or removes what it created.
  - Each write replaces the file atomically, and only while it is still the file that was read. The restore is aborted
    if you changed the file meanwhile.
  - It refuses a linked `.claude` or settings file, invalid JSON, a file over 1 MB and a folder with a `statusLine` of
    its own.
  - An entry left behind (the helper died mid-read, or your change stopped the restore) is removed when that status line
    next runs, and only if its command is exactly this helper's.
  - Other sessions of the repository are not reached. Over SSH it needs the connection's hooks grant.

### Hooks on your Mac

**Consent.** A fresh install's first launch asks whether you'll use agents on this Mac. Yes installs the hooks of the
agent CLIs it finds in your login shell; no turns this Mac's agent hooks off; Not Now and unanswered are no. After that,
Settings › Hosts › This Mac has one action per agent: **Install…**, which asks first and names the file it edits, then
**Remove**. Turning Chat mode or an agent on in Features never writes an agent's config here by itself. **Restore All
Defaults** installs the hooks here again, after a confirmation that names the files. A launch does not upgrade old
hooks, because their configs are shared files; Pi's extension, which is Dispatch's own file, is the exception (below).

**What is written.**

- Codex: `$CODEX_HOME/hooks.json` (default `~/.codex/hooks.json`) gets only `PermissionRequest`, `SubagentStart` and
  `SubagentStop`. Codex then asks you to trust the hooks in `/hooks`. Existing entries are not removed or migrated.
- Claude: `$CLAUDE_CONFIG_DIR/settings.json` (default `~/.claude/settings.json`) gets `PermissionRequest`, `PreToolUse`
  for `AskUserQuestion`, and the session, prompt, tool, stop and subagent lifecycle events.
- Antigravity: `~/.gemini/config/hooks.json` (agy's global hooks file) gets one hook named `dispatch` with
  `SessionStart`, `PreInvocation` and `Stop` handlers. They report sessions only: none can allow or deny anything.
  Installing replaces only the `dispatch` entry and removing deletes only it. agy's per-folder `.agents/hooks.json`
  files are never touched.
- Pi: `~/.pi/agent/extensions/dispatch-chat.js` (0600) plus a checksum receipt ([Pi's extension](#pis-extension)).
- Grok: nothing. Its list, transcript and screen say all Chat shows, and a hook of it could only deny. Its switches
  (Install on this Mac, its agent box on a host) decide only whether Chat reads and messages it.

**How the edit is made.** Dispatch only adds or removes entries whose command is its own. It refuses invalid JSON, a
file over 1 MiB and one that others can write, and aborts if the file changed while it was working. It replaces the file
atomically and writes the whole document again with its keys sorted, so your formatting changes: Codex's `hooks.json`
goes on one line, the others are pretty-printed. An existing file keeps its mode; a new one is 0600. There is no backup.

**What the hook does.** Its command is `~/.dispatch/bin/dispatch-helper hook {codex,claude,agy}`. It sends the hook's
JSON (your prompts, tool inputs and outputs, and the agent's replies) to the running helper over a Unix socket in
`~/.dispatch/run/`. It does nothing when no Dispatch helper is running, and a failure leaves the agent's own prompt in
charge. Grok also runs the hooks in Claude's `settings.json`; started by Grok, the command does nothing.

**Removing hooks.**

- Turning Chat off removes Dispatch's Claude entries for the current helper path. It leaves the Codex entries, because
  Codex's trust is keyed by each hook's position.
- To remove every Dispatch hook, from any helper version, run `~/.dispatch/bin/dispatch-helper uninstall-hooks`
  (`--dry-run` previews). It edits the Claude, Codex and Antigravity files above, keeps other handlers, settings, the
  file mode and symlinks, and drops matcher groups and events it leaves empty. Codex asks again in `/hooks` to trust
  your own hooks that sit after a removed one. Remove each agent in Settings › Hosts › This Mac first, or Dispatch may
  install them again. See also [Removing Dispatch](#removing-dispatch).

### Pi's extension

Pi loads every file in its `extensions` folder, into every interactive session. So before installing, Dispatch checks
every folder from `/` down to the extension's and the receipt's, both as Pi names them and as any link resolves:

- Each must be yours or root's and not writable by group or others (as OpenSSH's StrictModes asks of `~/.ssh`), except a
  root-owned sticky folder such as `/tmp`. A link on the way must be yours or root's. Missing folders are created 0700.
- A linked folder is followed when the link and the folder it names are yours. A linked extension file is refused.
- An extension or receipt that verifies as Dispatch's by its checksum but that others can write is repaired: they lose
  write and everyone loses execute. One that does not verify is left as it is and refused.
- When Dispatch refuses, `pi` still starts, without Chat, and Settings shows why.

A launch installs the extension again when it is out of date or writable by others. It also installs a missing one when
Pi is on in Settings, you said Yes (or used Install), and your login shell runs `pi`. Turning Pi off in Settings keeps
launches from installing it. **Remove** deletes both files.

The extension does nothing unless that Pi runs in a terminal Dispatch can show: one of Dispatch's own, or any tmux
pane (it looks for variables such as `DISPATCH_HELPER_ENDPOINT` and `TMUX`). There, while Pi runs, it
writes `~/.pi/agent/dispatch/sessions/<pid>.json` and listens on `/tmp/dispatch-pi-<uid>/<pid>-<uuid>.sock` (0600, token
required), through which it serves Pi's state (including the current editor text), model list, prompt, steer and abort.
Elsewhere it opens no socket, writes nothing and leaves Pi's UI alone.

### Hook receiver

The helper accepts a hook request only when all of these hold:

- The connecting process runs as your user.
- It descends from the program of a terminal this helper runs or follows, and that process is still the same one when
  the request is handled.
- The request is well-formed: a message of at most 1 MiB, and at most 128 clients at once.
- A Codex, Claude or Antigravity process is among its ancestors in that terminal.

The hook command tries its terminal's own socket first. It then looks for a running helper of your user whose `hooks`
record (`~/.dispatch/run/native-*/hooks`, 0600) lists that agent and conversation.

Approvals wait at most 45 s and questions at most 180 s while an app shows their chat; one no app shows goes back at
once. After that the agent shows its own prompt.

### Approvals and questions

- An approval card belongs to one live agent request. Before your decision is sent, Dispatch checks again that the
  process, conversation and request still match. Subagent requests are never shown, except Grok's: they are cards in its
  own terminal like any other and name the subagent.
- **Don't ask again…** on a Grok approval ends its questions for good: Grok then runs every command and edit without
  asking, in new sessions too. The Mac and the phone ask once more before they send it, and say so in the chat while it is
  on; the Watch does not offer it. Dispatch never chooses it by itself, and `/always-approve` turns it off.
- **Allow for This Session** (**This session** on the phone) shows only where the agent itself offers that choice:
  - Claude, when it suggests allow rules for the request. Dispatch passes those rules back for that Claude session only, and
    Claude then allows matching requests without asking until it exits.
  - Grok, for edits: it then allows edits in that folder, and of its memory, without asking until the session ends. The
    Mac's button says so in Grok's words when you point at it.
- Otherwise only **Allow Once** and **Deny** decide a request. Dispatch itself has no auto-approve, no "always allow"
  and no saved decision; the one saved by an agent is Grok's, above.
- Expired or invalid requests get an empty reply, so the agent falls back to its own prompt.

### Sending prompts

- A Codex started through shell integration gets your text over its own private App Server, on the socket whose peer the
  helper has verified ([Agent chat](#agent-chat)); nothing else is sent with it but the speed setting the terminal
  itself would name.
- For Claude and any other Codex, Dispatch types your text into the terminal as a bracketed paste, then presses Return. Before
  typing, it checks that exactly one matching agent is in the foreground, that the text has no control characters other
  than newline and tab, and (for Claude) that the agent is idle and its input is empty. Before pressing Return, it
  checks ownership again.
- Text starting with `/` or `!` is protected so the agent takes it literally. Pi receives prompts over its local socket.
- If Dispatch cannot tell whether a prompt was delivered, it never resends it automatically; the queue pauses instead. It
  goes on only when the agent's prompt still holds exactly that text, which shows it was never submitted.
  If it can no longer verify the agent, input is paused, but history and drafts stay.

### Attachments

The app reads only files you pick, drop or paste into Chat, once, in its own process, and uploads the bytes to the
helper on the agent's host. The agent never opens your original.

- Before upload the app strips location (GPS), Exif, IPTC and camera TIFF metadata from images, keeping the orientation.
  A JPEG is copied without re-encoding, a PNG re-encoded losslessly, a WebP with metadata becomes a PNG. A GIF, and any
  image without such metadata, goes byte for byte, with whatever else it carries (an XMP packet is not looked at).
- The helper writes each upload to `~/.dispatch/attachments/<random>/<name>`: a new folder (0700) and a new file (0600),
  every level checked to be yours and private and never reached through a symlink, at most 8 MB each. The name is
  reduced to letters, digits, `.`, `_` and `-`. The message names that copy, and the agent reads it with its own tools.
- Copies are kept so an agent can read one again later in its turn. Folders untouched for a day are removed when a
  helper starts, except those a message in the host queue (`state/queue/`) still names.
- For Claude Code, whose transcript keeps only the image data, the helper records which copies it sent with which
  message in `~/.dispatch/state/attachments/<hash>.idx` (0600; a SHA-256 of the message text, the copies' paths and when
  the send started, newest 200 messages per conversation), so history can show the thumbnail again.
- A connected app reads a copy back only from that folder and only under the same checks, for thumbnails on another
  device.
- The Mac's Quick Look preview writes a private copy to `$TMPDIR/Dispatch attachments/<uuid>/` (0600), deleted when the
  panel closes; the folder is removed at quit, and anything a crash left there at the next preview.

### Files and guarded folders

**Folders macOS guards** (Desktop, Documents, Downloads, the Photos library, iCloud Drive, each file provider's folder
in `~/Library/CloudStorage`, other apps' containers, removable and network volumes). The first read of one raises
macOS's consent prompt, for Dispatch.

- Files reads such a folder only when you ask for it: opening or expanding it, or its preview's Count size. Listing the
  folder that holds one does not open it, and the helper does not watch it, so a change inside shows when its parent is
  next read.
- The preview of any folder whose size count would walk into one (`~`, `~/Library`, `/Users`, `/`) also waits for Count
  size, until this session has listed inside it. A count that meets a folder it may not read leaves it out and says "at
  least".
- Git's status in a repository whose top holds such folders leaves them out, and says so.
- Places guarded by Full Disk Access alone (Mail, Messages, Safari, Contacts, Calendars) never prompt; a read there
  fails, and Files says where to allow it.
- Over SSH a Mac cannot prompt. The helper's read of a guarded folder fails with "Operation not permitted" unless that
  Mac allows full disk access for remote users (System Settings › General › Sharing › Remote Login), and Files says so.

**Files dropped or pasted on a files view** are copied by this Mac's helper, except an item it must not or cannot read.
A dropped item in a guarded home folder (Desktop, Documents, Downloads, iCloud Drive, another provider's folder) is
never opened by the helper, because its read would ask for consent to the whole folder. The app, which macOS lets read
what you dropped, copies such an item itself into a private `$TMPDIR/dispatch-drop-<random>/` folder, and the helper
copies from there. Any other item the helper is refused goes the same way. The folder is deleted when the copy finishes
or is cancelled, else at the next such drop. Nothing else in the guarded folder is read.

**Files copied or downloaded from a host.**

- Copy Path (⌘C) writes the paths to the clipboard and fetches nothing. Pasted on another files view, they copy the files.
- Download… fetches into `$TMPDIR/dispatch-download-<random>/`, then the app itself moves each item to the name and
  folder you chose. The helper is never given that folder. A new name is never replaced if something creates it
  meanwhile; a replacement the save panel approved is bound to that filesystem object and refused if it changes.
- Dragging a row to Finder fetches through `$TMPDIR/dispatch-promise-<random>/`, removed when the drag's copy ends.
- Copy scp Command only writes a command to the clipboard: nothing runs.

### Side conversations

`/btw` and `/side` start a separate agent process from the same executable and working directory, forked from the parent
conversation.

- `/btw` is read-only: no shell or network, no MCP servers or hooks, and every permission request is denied.
- `/side` has the agent's normal permissions. Dispatch shows one request at a time for you to decide, and denies a
  second concurrent one. Allow and Deny answer only the request that was shown when you chose.
- Closing the sheet ends the child process.

**Provider.** The child sends the parent conversation to its model provider again: the parent's own provider and model,
never the configuration's defaults.

- A Codex child starts its `app-server` with the parent's own `-c`/`--config`, `--enable` and `--disable` overrides,
  except those that decide what the child may do without asking: `approval_policy`, `approvals_reviewer`,
  `sandbox_mode`, `sandbox_workspace_write`, `sandbox_permissions`, `default_permissions`, `permissions`,
  `permission_profile` and `projects` keys stay the configuration's, as `-a` and `-s` do.
- It forks the thread on the model, provider and reasoning effort Codex reports for it. A fork whose reply names another
  model or provider is closed, and so is a fork of a Codex that does not report them. A Codex started with `--profile`
  (or `-c profile=…`) gets no side conversations, because the child could reach another provider.
- A Claude child runs on the parent's current model and effort.

**Environment.** The child does not inherit the helper's environment. Dispatch reads only named variables from the
parent agent's own environment (bound to the parent's process: pid, start time and executable) and passes those that are
set to the child, in memory only; values are never logged.

| Agent | Variables |
| --- | --- |
| Claude, always | `HOME`, `USER`, `LOGNAME`, `PATH`, `SHELL`, `TMPDIR`, `LANG`, `LC_ALL`, `LC_CTYPE`, `TZ`, `CLAUDE_CONFIG_DIR` |
| Claude, API and models | `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL`, `ANTHROPIC_CUSTOM_HEADERS`, `ANTHROPIC_MODEL`, `ANTHROPIC_DEFAULT_{OPUS,SONNET,HAIKU}_MODEL`, `ANTHROPIC_SMALL_FAST_MODEL`, `CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CODE_API_KEY_HELPER_TTL_MS`, the telemetry opt-outs |
| Claude, network | `HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY` and their lowercase forms, `NODE_EXTRA_CA_CERTS`, `NODE_USE_SYSTEM_CA`, `SSL_CERT_FILE`, `SSL_CERT_DIR`, `CLAUDE_CODE_CLIENT_CERT`, `CLAUDE_CODE_CLIENT_KEY`, `CLAUDE_CODE_CLIENT_KEY_PASSPHRASE` |
| Claude, cloud selectors | `CLAUDE_CODE_USE_BEDROCK`, `_VERTEX`, `_FOUNDRY`, `_ANTHROPIC_AWS`, `_ANTHROPIC_GOOGLE_CLOUD`, `_MANTLE`. One that is set (not empty, `0` or `false`), also in the settings' `env`, adds that provider's variables |
| Claude, Bedrock, Anthropic on AWS, Mantle | The AWS SDK's: `AWS_REGION`, `AWS_PROFILE`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_BEARER_TOKEN_BEDROCK`, the config and credential file paths, web identity and container credentials |
| Claude, Vertex, Anthropic on Google Cloud | Google Cloud's: `GOOGLE_APPLICATION_CREDENTIALS`, `GOOGLE_CLOUD_PROJECT`, `CLOUDSDK_CONFIG`, `CLOUD_ML_REGION`, … |
| Claude, Foundry | Azure's: `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_CLIENT_SECRET`, … |
| Claude, each selected provider | Its own `ANTHROPIC_*` and `CLAUDE_CODE_SKIP_*_AUTH` variables |
| Codex, always | `HOME`, `PATH`, `TMPDIR`, `LANG`, `LC_ALL`, `TZ`, `CODEX_HOME`, `OPENAI_BASE_URL`, `OPENAI_API_KEY`, `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY` and their lowercase forms, `SSL_CERT_FILE`, `SSL_CERT_DIR`, `CODEX_CA_CERTIFICATE` |
| Codex, the parent's provider | What the effective configuration names for it: its `env_key` and the variables of its `env_http_headers`. For `openai`: `OPENAI_ORGANIZATION`, `OPENAI_PROJECT`, `CODEX_API_KEY`, `CODEX_ACCESS_TOKEN`; for `ollama` and `lmstudio`: `CODEX_OSS_BASE_URL`, `CODEX_OSS_PORT`; for `amazon-bedrock` or a provider with an `aws` table: the AWS SDK's |
| Codex, `/side` only | Each enabled MCP server's `env_vars`, `bearer_token_env_var` and `env_http_headers` variables |

- **Claude's credential commands.** The helper scans the settings files the child loads
  (`$CLAUDE_CONFIG_DIR/settings.json`, else `~/.claude/settings.json`; the project's `.claude/settings.json` and
  `.claude/settings.local.json`; the managed `managed-settings.json`), at most 1 MB each, and takes each `$NAME` or
  `${NAME…}` in `apiKeyHelper`, `awsAuthRefresh`, `awsCredentialExport`, `gcpAuthRefresh`, `otelHeadersHelper` and
  `proxyAuthHelper`, and the cloud selectors in their `env`. Only those names and selector values leave the scan.
- **Codex starts twice** when the parent has variables only its configuration names: the first child only read the
  configuration and the parent thread's metadata. The model catalog's server (the Chat model picker) takes the same
  variables for the configuration's default provider, without MCP servers.
- **`DISPATCH_SIDE_ENVIRONMENT`** in the parent's environment names further variables (separated by spaces, commas or
  colons; at most 64) that no configuration names, such as those a credential script reads. The list itself is not
  passed on. Names must be portable; `DYLD_*`, `LD_*` and `DISPATCH_*` are never passed on, whatever names them.
- **Left out** unless `DISPATCH_SIDE_ENVIRONMENT` names them: anything else in the parent's environment, such as
  per-model region variables (`VERTEX_REGION_CLAUDE_*`), Claude MCP servers' `${VAR}` expansions, and a Codex provider
  `auth` command's own variables.

## SSH integration

### Plain SSH

Plain SSH always works:

- OpenSSH handles passwords, keys and host keys in the real terminal. Dispatch never sees them and does not parse
  `~/.ssh/config`. The one exception is a reconnect you start, whose prompts come to the reconnect strip
  ([Reconnect askpass](#reconnect-askpass)).
- Dispatch adds no agent forwarding, `SendEnv` or `SetEnv` of its own. Port forwarding and `-A` pass through exactly as
  you typed them.
- Non-interactive commands, and any configuration of your own for ControlMaster, ControlPath, ControlPersist or
  `RemoteCommand`, always get plain `ssh`.

### How a connection is made

- **Resolving.** Dispatch runs `ssh -G` to resolve the destination, which connects nowhere, and keeps only a SHA-256
  fingerprint of the result. After consent it resolves the master it is about to start the same way, because
  `Match command`, `Match sessiontype` and `Match exec` can pick another host, account, key or proxy for it. A result
  that differs in anything but the options that master sets itself (ControlMaster, ControlPath, ControlPersist,
  RequestTTY, the keepalive) runs your `ssh` unchanged, after the line "Dispatch SSH integration unavailable (…);
  opening plain SSH." Resolving runs a `Match exec` command of yours again.
- **The master.** An enhanced connection opens a private ControlMaster in `~/.dispatch/run/<pid>/` (folder 0700, removed
  when the login ends), using your normal ssh configuration. Every helper command then rides that master with
  `-F /dev/null`, `BatchMode=yes`, `ProxyCommand=/usr/bin/false` and `ClearAllForwardings=yes`, so a missing master can
  never trigger a fresh login. They ask for no PTY and no agent forwarding.
- **Session environment.** Variables your login sent with `SendEnv` (e.g. macOS's default `LANG LC_*`) are sent on every
  helper channel too, with the values of the terminal you typed `ssh` in. A login takes them from its own environment; a
  reconnect reads them from that login's process.
  - Only names the resolved `sendenv` patterns select are read, at most 64 variables and 32 KiB, never `DISPATCH_*`. The
    server's `AcceptEnv` still decides what it takes.
  - Values are never in any process's arguments: a login the helper starts reads them from a new 0600 file, which its
    `/bin/sh` removes before anything else. They are never saved. Debug test captures (`DISPATCH_CAPTURE`) mask each
    value.
  - For a login Dispatch only observed (the system's `ssh` run by its path), macOS 27 shows no process its environment,
    so its reconnect sends none of these ([integrations](integrations.md#ssh)).
- **Your ssh process** inherits the terminal's environment, including the `DISPATCH_*` variables. They reach the remote
  only if your own ssh config forwards them.
- **An `ssh` typed inside a host's terminal** belongs to that host. This Mac never labels it, never derives an `ssh`
  command or saved connection from what the host's helper reports about it, and never starts or reconnects one for it.
- **What the helper runs for a granted login.** A command the app asks this Mac's helper to open with a grant's scope
  must be an `ssh` that is the scope's own executable file and must resolve (`ssh -G`) to that scope. Anything else, a
  `/bin/sh -c` or another program wrapping ssh included, is refused before any of it runs. The helper's own wrappers are
  told apart by a mark inside the helper process, never by anything the app sends.
- **New space** on a host without the helper opens a separate connection (`BatchMode=yes`, `StrictHostKeyChecking=yes`)
  and runs a login shell to look for tmux.

### Typed mosh

An interactive `mosh` typed in a Dispatch terminal is run by the helper when it uses only options Dispatch knows: `-n`
or `--predict=never`, `-4`, `-6` or `--family`, `-p` or `--port`, `--bind-server`, `--ssh` and `--no-ssh-pty`. Any other
option, or no terminal, runs your own `mosh` unchanged.

- **Login.** It logs in with your `ssh` (or the `--ssh` command) on a private master, as a typed `ssh` does. Then,
  before you are asked for consent, it runs one read-only command on the host that looks for `dispatch-helper` on `PATH`
  and in `~/.dispatch/bin/versions`. It asks after the login, not before, because the grant is for what that ssh
  resolved to.
- **Without the helper.** When you choose plain SSH for that host, or no Dispatch app is there to ask, your own `mosh`
  runs with your arguments. Don't connect ends it.
- **With the helper**, set up as for `ssh`: when the grant has the [UDP transport](#udp-transport) and it answers, the
  terminal uses that, on your `--port` and `--bind-server`. Otherwise mosh carries it: the host's helper starts the
  host's own `mosh-server` (it must be installed), and this Mac's helper runs its own mosh client.
- **What crosses mosh** is a view of that one login's terminal: `mosh-server` runs `dispatch-helper mosh-view`, and the
  host's helper refuses to show it any other terminal. Everything else Dispatch does with the host stays on ssh.
- **The key and port** come over ssh. The key is given to the client process in its environment (`MOSH_KEY`), never its
  arguments. This side sends to the address its own ssh reached, and refuses a port outside the range you asked for
  (60000 to 61000 by default).

### Consent

- **Remote helper** (Settings › Features, on by default) decides whether the helper is uploaded at all. Off, every host
  connects over plain SSH, saved grants are kept, and a reconnect starts no helper. **Auto-confirm uploads** (off by
  default) chooses what happens the first time you connect: off asks with a sheet, on grants the sheet's defaults
  without one.
- The sheet, headed with the account and host the grant is for (`Connect to deploy@web`), offers Stats, Files (which
  also covers Git, [editing files](#files-you-edit) and [copying files in](#files-you-copy-in)), Agents (one box for Chat and the Codex, Claude, Pi and
  Antigravity hooks), and UDP transport. On a new host every box is checked but UDP transport. tmux comes with
  the helper. Return answers the sheet only once it has shown for 0.3 s, so a Return typed after `ssh host` never
  accepts the grant. The sheet and Settings › Hosts both say that Stats goes on recording after you disconnect
  ([Stats recorder](#what-the-helper-reads)).
- With **Agents** off the grant has neither Chat nor hooks: the host's helper reads no agent's conversation, sends
  agents nothing and edits none of their configuration.
- Settings › Hosts has Edit and copy in files, Chat and each agent's hooks apart. Hooks need Chat: turning Chat off turns them
  off, and turning one on turns Chat on. When these differ, the sheet's Files or Agents box shows a dash, and saving
  without touching it keeps them as they are: a host that only reads gains no writing. A host's closed row sums its
  login up as Stats, Files and Chat, struck through where off, with what is missing ("Files · read-only", "Chat · 3 of 5
  agents") and UDP only where it is on; its tooltip names every permission.
- For `ssh`, the sheet comes before the login: only `ssh -G` has run by then.
- Pressing **Don't connect** (Esc) or waiting 120 s aborts the `ssh` with status 130 and a line saying which. Dispatch
  never silently falls back to plain SSH then, and saves nothing.
- A login that finds the helper has no build for the host's platform falls back to the remote shell once, saying why.
  Dispatch remembers that until you change the login's choices.
- With **Auto-confirm uploads** the selection includes agent hooks and excludes UDP.
- A grant is tied to one ssh executable, destination, resolved-config fingerprint and remote user. Aliases that differ
  in any of these never share a grant, and neither does grouping hosts in the sidebar.
- Grants are stored in UserDefaults (`SSHIntegrationPermissions.v2`). Removing a permission takes effect on live
  connections. **Save & reconnect** can restore features the current login authorized; a new capability or a change of
  transport needs a fresh authenticated connection. **Reset** forgets the grants and revokes them on live connections.

### The helper on the remote host

- **Where it goes.** The app uploads its own build for the host's platform (macOS on Apple silicon, Linux arm64 and
  x86-64) to `~/.dispatch/bin/versions/<sha256>/dispatch-helper`.
- **What is checked.** Before every start, a fixed `/bin/sh` script on the host requires private permissions (umask 077,
  folders 0700, owned by you, no symlinks, `$HOME` not writable by group or others), a single hard link, and a matching
  size and SHA-256. A failed check starts nothing and says why. The hash is the only verification: there is no code
  signature.
- **What setup runs there.** `uname`, those checks, the upload when the file is missing, and the start. The iPhone sends
  the platform choice, checks and start as one command, and takes the separate steps only when that starts nothing. A
  gzipped upload is checked after it is expanded.
- **How it gets its grant.** The helper starts with no grant and as `dispatch-helper login` (a typed login) or `local`.
  It first says which machine and account it is. Only once this side has checked that does it get the grant
  (`permission.set`), which is also the ceiling for later changes on that connection.
- **A home folder that cannot run programs** (mounted `noexec`, or blocked by policy). When the uploaded file passes its
  checks but the shell's `test -x` refuses it, and the grant has **no agent hooks**, the helper goes to
  `$XDG_RUNTIME_DIR/dispatch/bin/versions/<sha256>/` instead, with the same checks. That folder must be set, absolute,
  yours and 0700, and is probed without writing. It is emptied when you log out of the host; an upload there removes
  other versions unchanged for a day. The helper's state stays in `~/.dispatch`.
  - A grant **with agent hooks** gets plain SSH instead, because hooks run `~/.dispatch/bin/dispatch-helper`, which such
    a home cannot run. On the iPhone, a host with **Chat** on has hooks in its grant, so it is plain SSH unless you turn
    Chat off.
- **When it fails**, the login opens the remote shell over the same connection and says why.
- **How long it runs.** It is a child of `sshd`, not a daemon, and exits when the connection closes. There are three
  exceptions, which run on after you disconnect: the server of the [UDP transport](#udp-transport), the
  [stats recorder](#what-the-helper-reads), and the queue drainer (below) while messages you queued wait.
- **Finding your programs.** Started without a typed login (as the iPhone app does), it first runs your login shell once
  (`$SHELL -lc`, no input, at most 3 s) to learn its `PATH`, so tmux and agents are found where your shell finds
  them. Your profile runs; nothing is written. To that `PATH` it appends the package folders it knows (Homebrew's,
  `~/.local/bin`, `~/.cargo/bin`, Nix's and the like), but only those no other account can put a program in: each, and
  every folder above it, yours or root's and not writable by group or others (a root-owned sticky folder passes; on
  macOS also one only the admin group may write).
- **Who can use it.** It has no credentials of its own. Any process running as your remote user can reach what it holds
  and use everything the grant allows, including running commands. Only other users are kept out.
- **Queued chat messages** for Claude Code, Pi, Antigravity and Grok are kept on the host, in `~/.dispatch/state/queue/`
  (folder 0700, one file per conversation, 0600, full message text), until they are sent or you remove them. Every
  Dispatch connection to that host sees and edits the same queue. A message is sent only to the exact agent process and
  conversation it was queued for. One that may have been sent when a helper stopped is paused for you and never sent
  again automatically.
- **The queue drainer** sends them while you are offline, have quit Dispatch, or have left the chat. When the host stores
  a message for an agent in tmux, its helper starts `dispatch-helper queue-drain`, a background process of your user, one
  per account (a lock in that folder); this Mac included.
  - *What it does:* it runs a helper of its own, opens tmux servers that already run and never starts one, and types each
    message into its agent's terminal once the agent is idle, as Chat does. So an agent goes on working on what you queued
    while nobody watches.
  - *What it does not do:* it answers no approval and no question (they wait in the terminal and for your devices), takes
    no part in agent hooks, opens no network port, and sends nothing you did not queue.
  - *What holds it back:* Stop, a paused message, an edit under way, and turning Chat off for the connection.
  - *When it ends:* about 20 seconds after nothing it can reach waits, after 24 hours at most, when Dispatch is uninstalled,
    and with the account's processes on a host that ends them at logout. What still waits goes with your next connection.
- **Clean-up.** Each helper start removes what no running helper holds: run folders of exited helpers, helper builds
  unused for a day, and attachment folders unchanged for a day that no queued message names.

### What the helper reads

Every grant includes the host's identity and running the login's shell. The rest depends on what you chose.

- **Host identity:** the machine ID (`/etc/machine-id` on Linux; on a Mac the hardware platform UUID, the same for every
  account), boot ID, uid, home folder, hostname and OS.
- **Stats:** CPU, memory, swap, load, uptime, network counters, and disk space for `/` and your home folder, and a
  process table (pid, name, CPU, memory) that covers every user's processes, from `/bin/ps` on macOS and `/proc` on
  Linux. The helper sends stats without being asked, at a rate set by when that client last asked for them: every second
  for 5 minutes after, every 10 s until 15, every minute until an hour, then (and before any ask) every 5 minutes. The
  app asks only while a stats view is open. On the Mac they stay in memory for up to an hour and are never written to
  disk.
- **Stats recorder:** so that a stats view shows the last 15 minutes as soon as you connect, a helper allowed to read
  stats starts `dispatch-helper stats-record` there, one per account and machine, this Mac included. It keeps running
  after you disconnect or quit Dispatch.
  - *What it keeps:* how much of the CPU, memory and disk is used, three percentages every 15 s for 15 minutes, in memory
    only. No process names, and nothing it reads is written to disk.
  - *Who can read it:* only your account there, over a socket in `~/.dispatch/stats/` (folder 0700, socket 0600). The app
    gets it only with the Stats permission. It opens no network port and starts nothing.
  - *When it ends:* 24 hours (awake) after the last connected Dispatch that may read stats; when `~/.dispatch` is
    removed; and at a restart of the machine, until Dispatch connects again. Uninstalling ends it at once. A host that
    ends an account's processes at logout ends it too; the history then starts at each connection.
- **Processes**, for agent discovery: executable, full argument list, working directory, open files and a short
  allowlist of environment variables ([Agent chat](#agent-chat)). Agent processes are verified again (pid, start time,
  executable) before every operation.
- **Agent sessions:** Codex rollout files and app-server socket, `~/.claude/sessions` and `~/.claude/projects`
  transcripts (with running subagents' files), Pi session records, and the transcripts of conversations a running
  Antigravity or Grok has open, with those of Grok's running subagents.
- **Files:** any regular file your remote account can read, by absolute path, with symlinks followed and no folder
  allowlist. Without this grant Chat can still read its own stored attachments.
  - Folders are listed one level at a time, without following symlinks: names, kinds, sizes and dates, at most 100,000
    entries or 4 MiB, marked when cut short.
  - While a client has a folder open the helper watches it and up to 256 of its subfolders for changes (4,096 watches
    per helper), never following a link at a watched path.
  - Text reads are capped at 2 MB. Byte reads continue to the end of the file unless the request gives a length.
  - Copying out packs the selection (symlinks stored as links, never followed) into a temporary
    `dispatch-pack-<random>.tar.zst` (0600) in that machine's temp folder. It is removed when the copy ends, the
    connection closes, or nothing has read from it for 10 minutes; one left behind goes after a day. This writes to disk
    with only the read grant: it writes the helper's own archive and never anything you chose, and its size is bounded
    (below).
  - What you copy from a host to this Mac lands without execute permission, at any depth (folders keep theirs), so
    a program, an app or a script from a host does not start until you `chmod +x` it. An interpreter still runs a script
    you give it. The Mac's own helper strips the permission, whatever the host's archive says. Copies to a host, between hosts and within this Mac keep it. The files
    are not marked as quarantined, so Gatekeeper does not check them, and a document, disk image or installer package
    opens as usual.
  - The Mac's preview fetches a host's video only when you press Play, into a temporary folder it deletes when you leave
    the preview. Files being read are kept in plain text in the Mac's `~/.dispatch/cache/` while in use.
- **Git** through the same grant: [below](#git).

### Files you edit

Edit and copy in files (`file.write`) lets the helper create and replace files as you: for the editor here, on the Mac
and the iPhone, and for the Mac's [copies](#files-you-copy-in). Commands to create folders, move or remove trees are
local only.

- **Only what you save.** The editor writes on Save (⌘S), and New File makes an empty file under the name you typed.
  Nothing is written while you type, when you leave, or by itself. A tab whose shell went to another host never saves
  there.
- **Only over what you read** (`files.save`). A save names the version of the file the text came from, and the helper
  refuses once the file is another: a version an agent or program wrote meanwhile is replaced only after you chose Keep
  Mine for that version. New File never replaces anything.
- **The file stays what it was.** Its mode, owner, extended attributes, encoding, byte-order mark and line endings are
  kept, and a symlink's target is written. A file whose bytes would not come back the same is not edited, nor one over
  2 MB. A file you may not write is refused, even where its folder would let it be replaced.
- **How it is written.** The new contents replace the file in one step. A file with another hard link, another owner,
  attributes a new file cannot have (on Linux any but an SELinux label), or on a file system without that step is written
  in place instead, and its old contents are put back if that fails. A crash in the middle of such a write can leave the
  file cut short.
- **Unsaved edits** are in memory only on the Mac: closing the tab, quitting and logging out ask first. The iPhone keeps
  them [on the device](#data-on-the-phone).

### Files you copy in

This takes Edit and copy in files (`file.write`) too. The iPhone copies nothing in.

- **Staging.** A file is written under a temporary name beside its target, then renamed into place. Folders and many
  files arrive as one archive, unpacked in a new hidden `.dispatch-copy-…` folder (0700) inside the destination and
  moved in last.
- **No unasked overwrite.** The destination folder and every overwrite are bound to the device and inode from the
  listing you acted on. If a name appeared or changed meanwhile, the copy reports it and does not overwrite it. A
  replaced file is swapped out and verified before it is deleted.
- **Names that differ only in case or Unicode normalization** conflict as the destination's filesystem compares them.
  What stays unknown is never overwritten.
- **Refused before anything moves:** absolute names, `..`, paths through a symlink, hard links, devices, symlinks with
  an absolute target or `..`, and any top-level name the app did not pack (an extra `.zprofile` beside the folder you
  dragged). Entry kinds and byte counts must match what the packer reported.
- **All or nothing.** If one entry of an archive cannot move in, those moved before it are taken back and every original
  is restored. Only when you, or something else, changed an entry meanwhile does part stay; the error then names each
  entry left and where each original is.
- **Leftovers.** The hidden folder is removed when the copy ends, is cancelled or its connection closes, but only while
  it and the destination are still the folders the copy started with. A helper killed mid-copy can leave it behind.

| Bound | Limit |
| --- | --- |
| Name or link target | 4,096 bytes |
| Entries in an archive | 1,000,000 |
| Expanded content | 64 GiB |
| Compressed data staged | 128 GiB |
| Free space left on the disk | 64 MiB |
| Archives waiting to be read | 2 and 64 GiB per connection, 8 and 128 GiB per helper |

### Git

Granted by Files and Git (`git.read`). For the Commits tab and branch names the helper runs `git` as you, in the folder
the tab shows, and only to read.

- **Commands:** `rev-parse`, `status`, `diff`, `log`, `show`, `for-each-ref` and `verify-commit --raw <hash>`, each with
  a fixed list of options. Nothing that commits, checks out, stashes, fetches or pushes runs.
- **For the history's dots and headings:** `show --numstat` of the commits in sight, for their sizes, and main's own `log`.
- **Refused:** `--output`, `--ext-diff`, `--textconv`, `--binary`, `-c`, `--git-dir`, `--work-tree` and `--exec-path`;
  paths that are not relative to the folder or climb out of it; and log and ref formats that name a configured format or
  would check a signature.
- **Environment:** only absolute `PATH` entries, an absolute `HOME`, `USER` and the C locale (no `GIT_DIR`,
  `GIT_EXTERNAL_DIFF`, `GIT_CONFIG_PARAMETERS`, `GIT_SSH*` or `GIT_PROXY*`), with optional locks and the diff's index
  refresh off, so it neither takes `index.lock` nor rewrites the index.
- **Configuration that would run a program is overridden:** system and user configuration are ignored (but for the
  ignore list below), and there is no fsmonitor hook, external diff, diff driver, textconv, pager or fetch for a partial
  clone. Immediately before every command the helper asks git which filters are configured and turns each one's commands
  off by name; a filter whose name git cannot be told to skip stops the command. Helper file writes cannot overlap that
  scan and the command.
- **Your own ignore list still counts:** for `status` the helper asks git for `core.excludesFile` as it stands in that
  repository (your configuration with its includes, the repository's own setting first) and passes that one path on, so
  Commits and Files leave out what your shell's git does, on each host by that host's list. The list holds patterns,
  never a program, and the question runs nothing and writes no trace your configuration names. A list set only in the
  system's configuration is not read.
- **Signatures** are checked only by `verify-commit --raw`, for a signed commit you select or open. It runs `gpg` or
  `ssh-keygen` on the host, found by absolute path, as you with your own `HOME` and `GNUPGHOME` (your keyring). SSH
  allowed signers come from your own git configuration, never the repository's, X.509's `gpgsm` never runs, and the
  repository cannot lower the trust a good signature needs.
- **Checking a signature never reaches the network.** Fixed options win over your `gpg.conf`
  (`--disable-dirmngr --no-auto-key-retrieve --no-auto-key-import --no-auto-key-locate`, no photo viewer), so no key is
  fetched or imported for a commit you only view. An unknown signer shows as unknown. A gpg too old for
  `--disable-dirmngr` (1.x, 2.0) is not run, and the check fails. So do checks on Linux while the running helper's
  executable was replaced or deleted. Every other command has every gpg program pointed at a path that does not exist.
- **What that costs:** a filtered file whose timestamps changed while its content did not may show as modified until
  `git status` in your shell refreshes the index. Git never runs inside a submodule's checkout, so edits there do not
  show.
- **Limits:** output at most 8 MiB (2 MiB unless the app asks for more), each command stopped after 20 s with everything
  it started.

### What a host can send back

This side does not trust a host's helper with the Mac or the phone.

- The local helper reads every notification and result a host sends in full and checks that its values are ones a
  correct helper sends (terminal sizes, version numbers, history ranges, trees, times, sizes, names, ids and counts all
  have bounds) before anything uses them. The apps check again.
- A host that sends something that does not read or is out of range loses its own connection, with the reason. The
  helper, this Mac's own terminals and other hosts go on. An out-of-range statistic is only dropped, and a malformed
  chat form is omitted on its own.
- Each host has its own budget of 4,096 calls waiting for an answer. A host that goes on talking for 120 s without
  answering one of the helper's own calls loses its connection.
- Nothing larger than the link's limit (12,000,013 bytes) goes to an app: it becomes an error or a value marked cut
  short ("This is too large to show…"). A chat's tool output or diff is cut at 8 MiB, with a line saying so.

### What the helper changes on the host

- **Agent hooks**, with the hooks grant: the files and events in [Hooks on your Mac](#hooks-on-your-mac), in the config
  folder the live agent process uses.
  - The edit adds only Dispatch's entries and keeps yours. It refuses invalid JSON, a file over 1 MiB, one that is not
    yours or that others can write, and one that changes meanwhile. It replaces the file atomically and keeps its mode.
    There is no backup.
  - **Your formatting is not kept.** Claude's `settings.json` is written again whole, with its keys sorted and on one
    line.
  - Turning off Claude Code or Codex hooks stops routing but **leaves the entries in place** on the host. A leftover
    hook does nothing once no Dispatch connection is live. Turning off Antigravity removes its `dispatch` entry.
  - Hook events forward their full JSON, up to 1 MiB each, to your Mac or phone, including prompts and tool input. An
    answer larger than that is not sent: the hook gets an error, and the question stays open.
- **Helper command:** `~/.dispatch/bin/dispatch-helper`, the stable path hook entries run, is a link to an immutable
  build in `bin/launchers/<sha256>/`. Every app that connects, from any device, publishes its own build there, and the
  link goes to the newest Dispatch version among them. On a host whose home folder cannot run programs, installing an
  agent's hooks fails with "Agent hooks are unavailable on this host: …" in Chat.
- **Pi:** [Pi's extension](#pis-extension) is installed when the host's Pi hooks are on and Pi is on in Chat mode,
  whether or not your Mac has Pi. It is removed again when Pi hooks are turned off.
- **Shell startup:** the login's shell starts through the same private startup files as a [local one](#local-shells).
  They define `ssh`, `mosh` and `tmux`, with the hooks grant also `claude`, `codex`, `pi`, `agy` and `grok`, unless
  you already have a function or alias with that name. Your rc files are sourced, never edited.
- **Agent control:** with Chat, the helper can type prompts into a verified agent's terminal or tmux pane,
  start agents for side conversations, and create tmux windows.
- **Commands:** the helper is a terminal server. Any grant lets the app open terminals on the host that run any command
  and type into them; tmux also lets it send tmux commands. The helper also connects to agents' own sockets.
- **Left behind after disconnect**, until you [remove Dispatch](#removing-dispatch) from the host:
  - in `~/.dispatch/`: helper builds in `bin/`, queued messages in `state/`, and chat
    attachments in `attachments/` for a day, or while a queued message names them (with their index in
    `state/attachments/`);
  - with the [UDP transport](#udp-transport): its server, with the terminals it runs, until it goes idle, and its
    `~/.dispatch/u<n>` socket and owner file while it runs;
  - while queued messages wait: the [queue drainer](#the-helper-on-the-remote-host), and its lock file in `state/queue/`;
  - with Stats: the [stats recorder](#what-the-helper-reads), until 24 hours after the last connection, and its lock file
    and socket in `~/.dispatch/stats/`;
  - on a host whose home folder cannot run programs: the helper in `$XDG_RUNTIME_DIR/dispatch/bin/versions/`, until you
    log out of the host;
  - the hook entries above, and Pi's extension unless you turned its hooks off;
  - tmux servers, with what runs in them.

### Removing Dispatch

Run `~/.dispatch/bin/dispatch-helper uninstall` on each machine (`--dry-run` previews). It removes every Dispatch hook
(as `uninstall-hooks`), Pi's Dispatch extension and its `dispatch/` folder when the extension is unmodified, older
helpers' empty `.dispatch-hooks.lock` files in the agents' folders, and `~/.dispatch`, and ends the stats recorder. It
refuses while a Dispatch helper runs on that machine. It keeps `~/.dispatch` when a hook file cannot be cleaned, so the
remaining hooks still run a helper that does nothing.

- Settings › Hosts does the same for you, showing the dry run first. **Remove helper…** on an SSH host forgets the host,
  then runs it there over SSH (keys or the SSH agent only). **Remove Dispatch from this Mac…** quits Dispatch, runs it
  here, and can also delete the app's settings, drafts and saved hosts.
- On a host whose home folder cannot run programs, run the runtime folder's copy instead
  (`$XDG_RUNTIME_DIR/dispatch/bin/versions/*/dispatch-helper uninstall`). Without one, delete `~/.dispatch` and
  `$XDG_RUNTIME_DIR/dispatch`, and remove any Dispatch hook entries by hand.
- The app itself goes to the Trash as usual. Installed with Homebrew, `brew uninstall --zap dispatch` runs this Mac's
  `uninstall` and trashes the app's files, settings and your color schemes; with Dispatch still running it keeps the
  hooks and `~/.dispatch` and says so.

### Reconnect

- A reconnect checks the machine ID, user, boot ID and grant again, and only reattaches to existing tmux
  sessions. A host restarted since the connection was made fails it.
- Before it logs in it resolves (`ssh -G`, connecting nowhere) both the connection's configuration and its own `-f -N`
  login, from the local folder `ssh` was typed in. A login that resolves to anything else, apart from what that login
  sets itself, is not attempted, and the reconnect bar says why.
- The shell it resumes sends the connection's SendEnv variables and asks for agent forwarding only when the connection
  did (`ForwardAgent` or `-A`). Once any session of a connection forwards the agent, sshd shows its socket to that
  connection's later sessions as well, helper channels included, as it does for any client.
- Anything you type while a connection is recovering is discarded, not queued.
- **Automatic reconnect** (off by default) logs in with `BatchMode=yes` only, so it never prompts, and stops when
  OpenSSH refuses the login instead of retrying it.
- A host whose saved spaces have no login left (restored at launch, or their tab closed) is opened with the saved
  connection's own scope, and checked the same way.

### Reconnect askpass

A reconnect you start logs in in a private terminal of this Mac's helper, never in a tab. `SSH_ASKPASS_REQUIRE=force`
makes OpenSSH 8.4 and later ask every prompt (a password, a key's passphrase, a one-time code, a confirmation, a
security key's touch) through the helper's askpass program, which sits with its socket beside the new master in
`~/.dispatch/run/` (folder 0700). The app shows the prompt in the reconnect strip of that host's tabs, or of the active
tab when none is open.

- **Only that login's ssh can ask.** The helper takes a prompt only from a process of your user running the helper's own
  executable, whose direct parent is the login's ssh executable, inside that login's terminal. Anything else, such as a
  `ProxyCommand` or `Match exec` command that learned the socket's path, is closed unanswered. Cancel refuses the prompt
  and ends the login.
- **Your answer** goes once from the strip's secure field through the helper to that process, which prints it for ssh
  and exits. Dispatch keeps no copy, writes it to no file or log, and test recordings note only that an answer was
  given. While the secure field has the keyboard, macOS secure event input keeps the keys from other apps (Show, which
  reveals what is typed, makes it a plain field).
- **The reconnect log** holds the attempt's steps and the login terminal's own output (OpenSSH's messages, banners) in
  the app's memory. It shows only when you open it, and goes once the host's connections recover or the app quits.
- An older OpenSSH ignores `SSH_ASKPASS_REQUIRE` and asks on the private terminal itself, whose text the log shows.

## tmux

- Dispatch switches to native tmux mode when tmux control-mode output appears in a terminal, but only while that
  terminal's foreground job is a tmux client, or ssh, mosh's client or Dispatch's own `ssh` viewer carrying one from
  elsewhere (by the executable's name; the job may also hold that program's own wrappers and nothing else). It checks
  this when the stream begins and again before every command it writes into the terminal. A control stream printed by
  anything else (a shell, `cat`, `curl`, a log) stays that terminal's output, and nothing is typed into the terminal for
  it.
- So `tmux -CC` under another program (`et`, `docker exec -it`), a renamed tmux, or one in a shell's background is not
  picked up.
- The stream is still not trusted. The ids it names must be tmux's own (`%N`, `@N`, `$N`). A paste buffer is read back
  only when its name is 1 to 64 printable ASCII characters with nothing a tmux or shell command line would act on. A
  stream is held to 4,096 sessions, windows and panes and 64 MiB per reply, sizes are bounded, and no stream can use up
  the helper's ids.
- A server command Dispatch forwards from a prefix binding is refused, by the app and by the helper, when it holds a
  shell's command, substitution, pipe or redirection characters, a `{` block or a control character. Only pane, window
  and layout commands (`helper/bin/src/native/tmux/request.rs`) and `send-prefix` are run.
- **What a transport still allows:** anything that writes to the far side of ssh or mosh in that terminal (the host, or
  text shown there) can spell a control stream, and Dispatch follows it, since it cannot tell a tmux there from a fake.
  Its commands then go to the host as Dispatch's fixed tmux command lines with only checked ids and names in them, and
  the app shows the windows the stream describes. It cannot make Dispatch type text of its choosing, and it reaches no
  shell on this Mac.
- In native mode Dispatch reads each pane's full scrollback, working directory, titles and paste buffers, and the
  server's prefix table. Paste buffers are copied to the macOS clipboard under the
  [clipboard rule](#terminal-content-clipboard-and-links).
- It sets a `@dispatch-window` option on windows and adds `DISPATCH_*` variables, `PATH` and `ZDOTDIR` to windows it
  creates. These stay after Dispatch quits, while the private folders they point to are deleted.
- A server opened by its socket (a reconnect, the iPhone) gets a control client (`tmux -C attach-session`) for each of
  its sessions, those started later outside Dispatch too. It only attaches: it never starts a session, and never
  attaches again to one the app detached. A typed `tmux -CC` shows only its own session.

Quitting doesn't ask for confirmation when only tmux tabs are open.

## UDP transport

A host with the helper can carry its connection over UDP instead of ssh's channel, as mosh does, so its terminals and
views survive a network change, a dropped ssh connection or a sleep.

- **Off until you turn it on, per host.** On the Mac it is **UDP transport** in the consent sheet and in Settings ›
  Hosts; on the phone, in New host and Edit host. It is unchecked for a new host and never added to an older grant.
  Without it the grant has no `udp`: the host's helper refuses to start a UDP server, and this side never asks for one.
  Everything else the grant allows is the same either way.
- **How it starts.** Once the host's helper has greeted over ssh, this side's helper asks it for a UDP server. That is a
  second copy, `dispatch-helper udp`, in a session of its own, so it outlives the ssh connection.
  - Its session key (16 bytes from the system's random source) is in its environment, which it removes as it starts, so
    its arguments never hold it and the programs it runs never inherit it. Processes of your remote user (and root) can
    still read a process's environment. The key and the port come back over the ssh channel.
  - This side sends only to the address its own ssh reached, on that port, never to an address the host names. A host
    reached through a `ProxyJump` or `ProxyCommand` stays on ssh's channel.
  - When no authenticated answer comes within 3 s (more on a slow link), as when a firewall drops UDP, the host stays on
    ssh's channel and the unused server is told to end. A server that names no epoch is refused, since its key would
    repeat nonces.
- **Where it listens.** On the address this host's ssh connection arrived at, so it is reached through the same NAT or
  port forward without opening the port on other interfaces; on every address when that is not known. The port is the
  first free one in 60001-60999. This side's socket takes a port the system picks.
- **What someone on the network can do.** Every datagram is encrypted and authenticated (AES-128-OCB, under a key
  derived from the session key for each connection epoch); one that does not authenticate is dropped unread. Someone on
  the path sees that UDP flows between the two addresses, when and how much, and can drop, delay or repeat datagrams.
  They cannot read, change or add anything. Calls, keystrokes and results are taken once and in order. The server
  answers the address the newest authenticated datagram came from, so replaying a fresh datagram from elsewhere can send
  its answers there until the viewer is heard again, which delays but reveals nothing.
- **Finding it again.** The server is kept for this side's helper: a socket `~/.dispatch/u<n>` (0600, in the 0700
  folder) and an owner file beside it. A later ssh connection from the same helper asks there and gets the same server
  back under a new epoch, with the same terminals.
  - An epoch another ssh login's request started begins with no grant, so a reconnect sets the grant you gave again
    before anything else. One the connection asked for itself keeps no more than it already had.
  - Any process of your remote user can ask that socket for the key, as it can use the helper itself.
- **How long it lasts.** The terminals it runs (native shells; tmux has a server of its own) keep running
  after ssh ends, the network goes or this Mac sleeps. It ends when its viewer says goodbye, 60 s after it started if no
  viewer ever reached it, on SIGTERM or SIGHUP, and after 24 hours without authenticated traffic from its viewer. Until
  then it runs unattended with its port open, also when this Mac's helper crashed. On the Mac, Idle UDP session
  (Settings › Features › Remote helper) sets that time, from 1 hour to 7 days; the phone keeps 24 hours.
- **Environment.** `DISPATCH_TRANSPORT` in this side's helper's environment can turn UDP off (`ssh`) or make it required
  (`udp`, for tests); it never grants UDP to a host you did not turn it on for. `MOSH_SERVER_NETWORK_TMOUT` (seconds) is
  the idle time. On the host, `DISPATCH_PROTOCOL_UDP_BIND` and `DISPATCH_PROTOCOL_UDP_PORT` change where the server
  listens.

## Dictation

The chat composer's microphone turns speech into a draft on the Mac; no audio or text leaves it. Engines and commands
are described in [dictation](dictation.md).

- **Microphone.** macOS asks once, on the first dictation. Dispatch listens only from start to stop: while the voice key
  is held, or in conversation mode from a click or a tap of the key until the next one. Conversation mode also stops by
  itself while Dispatch isn't the frontmost app or the screen is locked (it listens again when you come back), and after
  5 minutes without speech.
- **The voice key** (right ⌘ unless Settings › Keyboard › Dictate chooses another or none) is an in-app event monitor,
  active only while Dispatch is frontmost. It needs no Accessibility or Input Monitoring permission.
- **Recordings** are kept in memory only until transcribed, never written to disk. The text goes into the draft, and
  drafts are saved like typed ones. Nothing is sent until you send, by hand or by voice.
- **Voice commands** start with a wake word. They switch spaces and tabs, show or hide the sidebar, or act only on the
  chat the window shows: send or steer its draft, edit the draft, stop the agent's turn, deny a permission request, or
  pick an option of the agent's question. No voice command allows a permission request, and none types into a terminal.
- **Reading aloud** uses macOS's on-device speech synthesizer for the chat's replies, permission requests and questions,
  and names other chats that finish or need you. Nothing is sent anywhere; the microphone is ignored while it speaks.
- **Apple (default).** On macOS 26 and later, Speech's `SpeechAnalyzer`, which runs on the Mac; the first dictation in a
  language may have macOS download that language's model. On macOS 14 and 15, `SFSpeechRecognizer` with
  `requiresOnDeviceRecognition`: it fails rather than send audio to Apple, and macOS also asks for **Speech
  Recognition** permission.
- **Whisper and Parakeet** run in the app (Whisper as a Swift port of whisper.cpp; Parakeet, NVIDIA's TDT 0.6B v3 under
  CC BY 4.0, as Core ML models FluidInference converted). Settings downloads the models you choose from
  `huggingface.co/ggerganov/whisper.cpp` and `huggingface.co/FluidInference/parakeet-tdt-0.6b-v3-coreml` (one pinned
  revision). A model is used only once every file's size and SHA-256 match the values built into the app. It is kept
  until you delete it in Settings, and stays in memory for 3 minutes after a dictation. macOS keeps its compiled copy of
  Parakeet in its own cache.
- **Model downloads** are `https` only, in a session of their own: no cookies, cache or stored credentials. A redirect
  is followed only to `huggingface.co`, `hf.co` or a Hugging Face CDN host (`*.hf.co`, `*.huggingface.co`), at most 5
  times; another host, a downgrade to `http`, a different port or a URL carrying a user name ends the download before
  that address is contacted. Bytes past the file's published size are neither read nor written.

## Data stored on your Mac

The app's folder, `~/Library/Application Support/Dispatch/`, is owner-only (0700), set at every launch. **On launch**
(Settings › General) is Start fresh, Reopen spaces (default) or Reopen spaces and history.

| What | Where | Contents | When | Protection |
| --- | --- | --- | --- | --- |
| Settings | `…/Dispatch/Local/settings.json` | Preferences, including the starting folder and the startup command, which is typed into each new local shell | On change | 0600, atomic. Never replaced by defaults: an invalid field falls back alone, and a file that can't be read is moved aside by the next save, which Settings names |
| Spaces | `…/Dispatch/host-session.json` | Spaces, tabs, titles, folders and the agent running in a tab; host records; SSH executables, options, destinations, and the local folder each `ssh` was typed in; remote uid and boot ID; tmux sessions; what each tab showed (for Files: paths, filters and hashes, no file contents). No credentials or launch commands | On window close and quit, unless Start fresh. Deleted when Start fresh is chosen | 0600, atomic |
| Saved chats | `…/Dispatch/saved-chats.json` | Each tab's chat as far as it was loaded: messages, tool steps with their commands and output, patches, attachment names and thumbnails, the conversation's id, title and model | Only on a normal quit with Reopen spaces and history. Deleted early in the next launch, ignored after 7 days, and deleted when another choice is made | 0600, atomic, excluded from backups. Capped at one scrollback's size per chat and 1/32 of RAM in total |
| Terminal output | `…/Dispatch/terminal-history.json` | The raw text of plain local and SSH tabs: commands, output, and anything else visible, possibly secrets. Not tmux tabs | As saved chats | As saved chats. Replayed without control sequences |
| Chat drafts | `…/Dispatch/durable.sqlite` (with its `-wal` and `-shm`) | Each conversation's draft (and one an iPhone queue edit set aside), plus a copy of each prompt from before it is sent until delivery is confirmed; attachments' names, sizes, host paths and small thumbnails (the files stay on the host) | 300 ms after typing stops, and at most every 2 s | 0600, excluded from backups; a draft not edited for 30 days is deleted. A database that can't be read is moved aside (`durable.sqlite.unreadable-…`, kept) and drafts aren't saved until the next launch |
| Launch cache | `…/Dispatch/cache.sqlite` | Opened with `durable.sqlite`; the Mac stores nothing in it (the iPhone does) | At launch | 0600, excluded from backups |
| Decision history | `…/Dispatch/Safety/decisions.tsv` | [Decision history](#decision-history) | On each decision | 0600, excluded from backups |
| Helper files | `~/.dispatch/` | `bin/` helper builds and the stable link hook entries run; `run/` folders of running helpers and logins ([Local shells](#local-shells)); `state/queue/` queued chat messages in full, `state/attachments/` which copies each message sent; `attachments/` copies of files you attached in Chat; `cache/` plain-text copies of host files a read is using | Run folders last as long as their process; a queued message until it is sent or removed; attachment folders a day after they last changed, unless a queued message names them; a `cache/` copy until no read uses it, one never finished a day | Folders 0700, sockets 0600 |
| Color schemes | `~/.config/dispatch/themes/` | Your own color schemes, as Ghostty theme files: colors only | When you make, add or import one; deleted (to the Trash) in Settings; kept by Reset and Remove Dispatch | Default file mode, atomic |
| Dictation models | `…/Dispatch/Whisper/`, `…/Dispatch/Parakeet/` | The model files you downloaded | When you download one in Settings; deleted there | Default file mode |
| Diagnostics | `~/Library/Logs/Dispatch/Diagnostics/` | Chat scroll and viewport events and geometry. Row IDs are replaced with keyed hashes; no conversation text, hosts or paths | Only while **Diagnostics** is on (off). Turning it off doesn't delete existing files | 0600, rotated at 4 MiB |
| Chat log | `~/Library/Logs/Dispatch/Chat/` | When a chat opened and a message was sent, refused, retried or stopped: the time, the agent and its version, whether it is remote, a reason code, how long it took. Chats are random tokens that change with each launch; no messages, titles, paths, hosts or accounts | While **Chat log** is on (on). Turning it off doesn't delete existing files | 0600, two files of at most 1 MiB, excluded from backups |
| UserDefaults (`yachts.dispatch.pilot.app`) | `~/Library/Preferences` | Chat and hook switches, SSH grants (`SSHIntegrationPermissions.v2`), host records (`HostRegistry.v1`), muted tmux sessions by their server's key (`MutedSessions.v1`), window frame, the sidebar's width and state | On change | Default |

Full approval cards, statistics and model lists stay in memory. Agent histories and tmux sessions belong to
those tools. The system log gets little and no terminal or chat content; why a host's integration fell back to a plain
shell is logged as a reason only, never a host or an account.

**Reset (Settings › General › Troubleshooting).** Dispatch quits without saving its spaces or terminal
output, runs this Mac's helper `uninstall` (every Dispatch hook, Pi's extension, `~/.dispatch`), then deletes everything
in `~/Library/Application Support/Dispatch/` but the dictation models, the diagnostics and chat logs and this build's
UserDefaults, and opens again as a fresh install. It keeps your color schemes, as Remove Dispatch does. Nothing changes
on SSH hosts.

**Restore All Defaults (the bottom of every Settings page).** After a confirmation that lists what changes, every
setting goes back to a fresh install's, except the automatic updates answer and the setup sheet's record. Chat mode and
every agent turn on, and their hooks are installed on this Mac again (the confirmation names the files). Nothing is
deleted: your color schemes, saved hosts and SSH grants stay.

**Imports and export (Settings › General › Import & export).** Only when you ask, Dispatch reads the settings of Ghostty
(its config files and the files they include), iTerm2 (`com.googlecode.iterm2`) or Terminal (`com.apple.Terminal`), and
shows what it would take before applying anything. It never changes those files. It always reads Ghostty's own themes
folder (`~/.config/ghostty/themes`) to list its schemes.

- Importing a Dispatch export lists what differs from yours. The startup command, the shell, and the security,
  clipboard, Kitty graphics and SSH helper switches are listed apart and unchecked until you check them. The setup
  sheet's record and the automatic updates answer are never imported, and a scheme of yours is never replaced.
- Export writes a folder you choose with a Ghostty `config`, your color schemes, and `dispatch-settings.json` (all of
  Settings, including the starting folder, shell and startup command).

## Offline Mac agent runs

Run a self-contained, local command against one selected directory. Check the project's file list first:

```sh
/Applications/Dispatch.app/Contents/Resources/dispatch-helper isolate "$PWD" /bin/ls -a
```

Replace `/bin/ls -a` with an **absolute path** to a trusted offline agent and its arguments. The selected directory is
the working directory; supply the entire model and any input files there. The command can read **everything** in it,
including hidden files, so choose a narrow project directory without credentials. The helper rejects the filesystem root
and the current home directory. Avoid secrets in arguments, which may be visible to local process monitors.

The helper launches the command through macOS `sandbox-exec` with a fixed, default-deny profile.

- **Allowed:** reading the workspace, the selected executable and specified system files, running the tool and system
  commands, and forking children under the same restrictions.
- **Not granted:** network operations, and filesystem writes apart from the null device.
- **Input and output:** the launcher clears the environment, supplies a system PATH and locale, drops inherited handles,
  disconnects stdin and the controlling terminal, and returns up to 2 MiB of merged text after removing terminal control
  characters. Review output before acting on it.

A process that needs a writable cache, provider connection, credential, interactive login or extra runtime files may
fail. Startup failure is final: Dispatch never retries the command without the profile.

This opt-in path is only for local Mac command-line jobs; ordinary terminals, Chat launches, hooks and SSH hosts remain
outside it. macOS marks `sandbox-exec` deprecated, and its private profile language can change. This is a process
restriction on a trusted OS, with no CPU, time or process-count quota. It does not isolate a compromised OS, make output
trustworthy or protect against resource exhaustion.

## Decision history

**Safety overview** (Settings › Hosts on the Mac, Settings › Privacy & data on the iPhone) shows the retained count, sequence number and latest SHA-256
fingerprint of the decisions Dispatch recorded. Use **Export decision history** (**Export…** on the Mac) to save a text
copy. Keep the fingerprint in a separate trusted location. From a checkout, check the exported file using Python 3.

```sh
python3 scripts/verify-safety-history.py dispatch-decisions.txt
python3 scripts/verify-safety-history.py dispatch-decisions.txt --checkpoint "$SAVED_FINGERPRINT"
```

The first check verifies internal consistency. The second requires a saved fingerprint to occur in the linked records or
immediately precede the retained window. A checkpoint cannot establish whether later choices are missing. Anyone with
sufficient access to the device can delete or replace local history, and without an independent checkpoint a complete
rewrite or loss of the newest records can go undetected.

**What is recorded:** main and side agent approval choices, including Watch responses handled by the phone, unsafe paste
decisions, saved host permissions and removals, phone host trust decisions, Mac hook choices and changes to selected
security settings. A terminal handoff can be automatic, and a permission save can result from auto-confirm. Entries
record choices made by Dispatch. They cannot prove who acted, that a helper applied the choice, or that a command ran.
Ordinary shell commands, form answers, outside changes and decisions made directly in other programs are outside this
history.

**Format.** Each UTF-8 line has ten tab-separated fields ending in LF: `v1`, sequence, Unix milliseconds, event, choice,
SHA-256 of the scope identifier, SHA-256 of the operation, sorted comma-separated capabilities, previous digest and
record digest. Unused identifiers hash the empty string. The first predecessor is 64 zeros. The record digest hashes the
exact first nine fields joined by tabs without a trailing separator or newline. Times use the device clock. Files omit
raw commands, messages, credentials, answers and clipboard contents, but fingerprints can correlate events and may be
guessable for common inputs. Treat exports as private.

**Storage.** The app keeps the latest 1,024 decisions in `Safety/decisions.tsv` under its Dispatch application support
directory, owner-only and excluded from backup. The phone can read it after first unlock. Writes happen in the
background and can be lost on abrupt termination. A failed verification blocks further writes to the damaged history,
and the overview reports read or write failures; approvals and revocations can still proceed. Reset on Mac or either
Remove all data option on iPhone clears the file. Exported copies stay where you saved them.

## Checking access

For plain SSH, untick **Upload the Dispatch helper** in the Mac's sheet (**Dispatch helper** in Settings › Hosts), or
turn **Helper** off when adding or editing a host on iPhone, then save. This clears all helper features
including UDP. It preserves the ability to run commands as the SSH user. Previous installations, hooks, remote
processes and data remain on the host.

**Safety overview** (Settings › Hosts on the Mac, Settings › Privacy & data on the iPhone) separates saved choices from live helper permissions, since a saved change can
require a new connection. The phone shows the login grant and updates it when a live permission change is acknowledged.
These views include what can remain after a disconnect. They cannot enumerate other programs running on a host.

## Notifications

With **Notifications** on (default), Dispatch asks macOS for notification permission. When an agent needs you while its
pane isn't visible, it sends a notification: the tab's name as the title, the event, space and host in the subtitle, and
up to 160 characters of the agent's reply, the requested operation or the question as the body.

These can appear on the lock screen, depending on your macOS notification settings. With **Show previews** set to When
Unlocked or Never (System Settings › Notifications › Dispatch), a hidden banner shows only "An agent needs you". Turning
**Notifications** off removes notifications already delivered. The Dock badge (on) shows how many panes are waiting.

## Build and distribution

- **Signing.** Local builds are ad-hoc signed with the hardened runtime and are not notarized. The
  [release pipeline](releasing.md) re-signs the Mac app and its nested code, the macOS SSH helper included, with
  Developer ID, then notarizes and staples the app and its DMG. The Linux SSH helpers are not signed. The one
  entitlement is `com.apple.security.device.audio-input`, for dictation.
- **Permission prompts.** On the Mac, Dispatch itself asks for notifications, the microphone and, on macOS 14 and 15,
  Speech Recognition (both on the first [dictation](#dictation)). macOS may also ask for local network access when
  Dispatch connects to a host on your LAN, and for a [guarded folder](#files-and-guarded-folders) when it is first read.
  Programs in its terminals raise their own prompts in Dispatch's name.
- **No hidden entry points.** Dispatch registers no URL schemes, services, AppleScript support or login items.
- **Test hooks.** Release builds leave out the helper's capture and replay hooks. In Debug builds, setting
  `DISPATCH_CAPTURE` for the app makes every helper it starts, SSH ones included, write its I/O to trace files; treat
  them as unredacted, though known secrets such as SendEnv values are masked.
- **Build inputs.** Setup asks before downloading. Downloads are `https`-only, pinned by SHA-256
  (`scripts/build.lock.json`, `scripts/test-tools.lock.json`), and kept under `build/`. The helper, on the Mac, on SSH
  hosts and linked into the iPhone app, takes no package from a registry: its lock files name only its own packages,
  which every helper build checks before it starts (`scripts/helper_lock.py`), and it builds offline.
- **Tests.** Prefer the [test VM](vm_testing.md): desktop tests take over the desktop. While testing, the app, its
  helpers and every terminal and agent they start live in the run's test home, not the account's, and shells start
  without `login(1)`. The runner's unprivileged loopback sshd does log in as your account and writes its login records.
  See [testing](../test/README.md).

## Dispatch for iPhone

The iPhone app ([docs/ios.md](ios.md)) is sandboxed like every iOS app. Releases are Ad Hoc, signed for registered
devices only and served from a private address ([releasing](releasing.md#iphone)). It runs nothing on the phone but
itself. On each host it runs the same helper as the Mac, with one grant narrowed by per-host switches, unless the host
goes without it (plain SSH, below): then it installs nothing and opens only login shells.

### Network

- The only connections it makes are SSH to the hosts you add, at the address and port you typed; for a host you turned
  the [UDP transport](#udp-transport) on for, UDP to the address that SSH connection reached; and the dictation model
  downloads you start in Settings › Dictation (as on the [Mac](#dictation)). Apple dictation can also request a
  system-managed language model. There is no telemetry, analytics, crash reporting, update check, push service or
  iCloud.
- iOS asks once for **Local Network** access; hosts on your LAN need it, hosts on the internet don't. Network changes
  are watched (no traffic) only to reconnect sooner.
- **Dictation** works as on the Mac: iOS asks for the **microphone** on the first dictation, recognition runs on the
  phone, and the recording stays in memory until it is transcribed. **Conversation mode** listens continuously to the
  one conversation it was started in, until you end it, leave the conversation, the app goes to the background, or 5
  minutes pass without speech. What it hears becomes messages sent to that agent; its other words edit the message, stop
  the turn or deny a permission request, and never allow one. It reads replies aloud with iOS's on-device synthesizer
  (Personal Voice only if you allow it) and ignores the microphone while it speaks. Nothing but the sent messages leaves
  the phone.

### SSH algorithms

- The iPhone SSH engine offers the three [RFC 10042](https://www.rfc-editor.org/rfc/rfc10042.html) hybrid exchanges
  before classical key agreement: ML-KEM-768 with X25519, ML-KEM-1024 with P-384, then ML-KEM-768 with P-256. The server
  must offer a common method. A hybrid exchange alone says nothing about which signature authenticates the host.
- For host verification and user authentication it supports
  [composite ML-DSA-87 with ECDSA P-384](https://datatracker.ietf.org/doc/html/draft-ietf-sshm-composite-sigs-01) and
  [standalone ML-DSA-87 and ML-DSA-65](https://datatracker.ietf.org/doc/html/draft-sfluhrer-ssh-mldsa-08). Both
  components of a composite signature must verify. Existing host algorithms keep priority, so a server that offers both
  a classical and an ML-DSA host key still negotiates the classical one. Replacing the trusted key requires explicit
  verification.

### Host keys

- **Trust on first use.** The first connection to a host and port shows the key's algorithm and SHA-256 fingerprint;
  nothing is sent past the key exchange until you tap Trust. A trusted key is kept per host and port
  (`known_hosts.json`).
- **A different key or algorithm later is a hard stop.** The sheet shows both fingerprints and offers only Remove and
  retry, which forgets the old key and asks again. There is no "connect anyway". Background refresh never asks: an
  untrusted or changed key fails that run.
- **Every rekey is checked too** (the engine rekeys after 1 GiB, 2^31 packets or an hour; servers after their own
  limits), within the handshake timeout. Every later exchange must present the first one's key and algorithm again,
  signed. Anything else (another key, a certificate, or the same key under another signature algorithm, which OpenSSH
  would accept) ends the connection before that exchange's keys carry anything. A rekey never asks you; the reconnect
  that follows checks the key as usual.
- **Before the key is checked** (pre-authentication bounds), the engine decodes no certificate at all, ends the
  connection at a third `EXT_INFO`, refuses a packet longer than 256 KiB from its length field alone, and fails a
  channel whose server announces a maximum packet size of 0. The other limits are in the
  [engine's README](../Mobile/Transport/Sources/SSHEngine/README.md#limits).
- **An unreadable `known_hosts.json` fails closed:** no host connects and nothing is trusted or asked about until you
  choose Retry or Reset in Spaces. Reset sets the file aside (kept until Remove all data), and every host asks about its
  key again. A trusted key that could not be saved stays trusted for the run, and Spaces says so.
- Removing a host forgets its key unless another host uses the same address and port.

### Keys and passwords

- **New keys** are ED25519, made on the phone. The private half is a Keychain item without biometry,
  `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, never synchronized, so connecting signs without a Face ID prompt.
- **Secure Enclave** keys (P-256) are made inside the enclave behind a `biometryCurrentSet` access control and never
  leave it. Every signature asks Face ID, and enrolling another face or turning Face ID off makes the key unusable. They
  are the choice for a key that must never sign unattended.
- **Imported keys** can be OpenSSH private keys, with or without a passphrase (`ssh-mldsa87-p384` among them), or, for
  `ssh-mldsa-65` and `ssh-mldsa-87`, an unencrypted PEM `PRIVATE KEY` with an
  [RFC 9881](https://www.rfc-editor.org/rfc/rfc9881.html) PKCS#8 32-byte seed. For encrypted files the private comment
  is left out of the saved label and shared public key. A passphrase is checked at import; a wrong one never replaces a
  key that works.
- **Protection of software secrets.** Imported keys, their passphrases, host passwords and Secure Enclave keys' handles
  are Keychain items of the class above: readable by the app once the phone has been unlocked since it started, also
  while it is locked, so connecting, a watch request or background refresh logs in while the phone is in a pocket. The
  trade-off: code running as the app on such a phone can read a software key or password while it is locked. They still
  never leave the device, sync or reach a backup, and a Secure Enclave key is never used without Face ID.
- Older software keys protected by Face ID keep that protection, and background reads of them fail instead of prompting.
- Keyboard-interactive answers are sent and not stored. Copy and Share public key give out only the `authorized_keys`
  line.
- **Importing** takes a file, or the clipboard through the system's paste button. No text field holds or shows the key,
  so no keyboard, yours or a third party's, can read it. Over 64 KiB is refused, and a file is read no further than
  that. The app does not clear the clipboard.
- **App switcher.** While Import key, New or Edit host, or a login's questions show, a plain cover goes over the whole
  window as the app enters the background, before iOS takes and stores its picture. Other screens, terminals and chats
  among them, are not covered.
- **Replacing.** A password is replaced in one Keychain update. A key file imported again is stored with its passphrase
  beside the old pair; `keys.json` then switches to it, and only then does the old pair go. A failure at any point leaves
  a pair that works.
- **Removing.** When the Keychain refuses to remove a key, a replaced file or a password, the app stops using it all the
  same, and Spaces says that it is still there, with Retry. Its Keychain account name (an id, never the secret) stays in
  `keys.json` and is tried again at each launch.
- **Direct logins.** The engine asks the server whether it takes a key (the public key only), and signs once it says
  yes. A key that already logged in at the same address, port and user is sent signed at once on the next connection
  there. The server learns nothing more: the same public key, and a signature over this connection's session id, which
  no other connection accepts. For this the app remembers the address, port, user and the key's fingerprint in
  `key-logins.json`, until no saved host has them or another key logs in there. A refused direct attempt costs one
  failed login counted by the server and, with a Secure Enclave key, a Face ID prompt. Passwords and
  keyboard-interactive answers are never sent this way.
- **Secrets in memory.** The app reads a key file and passphrase from the Keychain for each login attempt and overwrites
  its own copies with zeros (`memset_s`) when the attempt is over, the request arrays for key files, seeds and enclave
  handles included. The phone's helper keeps the credentials one connection logs in with only while that connection
  lasts, and zeroes them, and its copies of passwords and answers, when it goes. **Not wiped:**
  - the passphrase as the one Swift `String` the request carries it in, the encoded request on its way to the helper,
    and the helper's decoded copy of it;
  - the buffer the Keychain returns;
  - passwords, Swift `String`s from the Keychain until the login ends;
  - what you type (a password, a passphrase, a keyboard-interactive answer), which passes through SwiftUI text fields as
    `String`s;
  - a Secure Enclave key's handle, useless off this phone's enclave, kept for a host's reconnects until its run ends; the
    helper also drops every handle it has when a Secure Enclave key is deleted.

  None of these copies is written to disk. Debug builds remember the requests they made in test runs only, without key
  files, seeds, handles or passphrases.

### Data on the phone

Everything stays on the phone: no iCloud, no sync, and the app's files are excluded from device backups, so a backup
restored onto another phone brings no host, key, password or trusted key along. Files are in the app's Application
Support, owner-only (0600), written atomically, in data protection class C (`completeUntilFirstUserAuthentication`):
like the passwords, readable after the first unlock since the phone started, so a watch request with the phone locked
can use them. The saved chat history is class B.

| What | Where | Contents |
| --- | --- | --- |
| Hosts | `hosts.json` | Name, address, port, user, which key or password (the secret is in the Keychain), multiplexer preference, the per-host switches, order, last connection, the OS and machine colour the helper reported, or the colour you picked |
| Trusted host keys | `known_hosts.json` | Algorithm and key per host and port |
| Direct key logins | `key-logins.json` | Per address, port and user of a saved host: the fingerprint of the key that logged in there |
| Keys | `keys.json` | Names, types, `authorized_keys` lines and fingerprints; private halves in the Keychain. The account names of removed secrets the Keychain still holds |
| Chat | `durable.sqlite`, `chat-markers.json`, `cache.sqlite` | Queued messages until delivered and drafts (each kept 30 days after its last edit); seen times and mutes; the last agent and the model menus seen. An unreadable `durable.sqlite` is moved aside and kept, and nothing new is saved until the next launch |
| Launch cache | `cache.sqlite` | Per host the last identity, OS and homes, multiplexers, space, tab and pane names and folders, and Agents' rows with at most 280 characters of the last message and the conversation's title; for a plain SSH host its shell tabs' numbers, titles and times, never their screens. No full transcript or SSH credential fields, but previews and names are not scrubbed and can contain sensitive text. Unreadable, it is deleted and rebuilt |
| Files being read | `Library/Caches/dispatch-helper/` | A host's file or image while the app reads it, in plain text; removed once released |
| Activity | `cache.sqlite` | When each pane last changed (seen live), at most 400 panes per host and 60 days |
| Unsaved edits | `file-edits/<host>/<sha256 of the path>.json` | The path and whole text of a file edited in Files and left unsaved as the app or its screen went; class B. Gone once saved or discarded, with the host, and after 30 days |
| Chat history | `chat-history/<host>/<sha256 of the pane>.chat` | With Keep history on this iPhone: what each chat showed, compressed; class B, at most 32 MiB per chat and 512 MiB in all |
| Decision history | `Safety/decisions.tsv` | [Decision history](#decision-history) |
| Chat log | `chat-log/` | As the Mac's [chat log](#data-stored-on-your-mac), while Settings › Privacy & data › Keep a chat log is on (on); turning it off deletes it. It leaves the phone only when you share it from there |
| Spaces | `spaces.json` | Per host: the space New tab goes to, collapsed sections, the phone's order of its spaces (keys hold tmux session names) |
| Settings | UserDefaults | Appearance, fonts, filters, notification and dictation choices, Background refresh; nothing that names a host |
| Notification sound | `Library/Sounds/ships-bell-<fingerprint>.wav` | Synthesized by the app, nothing personal |
| Dictation models | `Whisper/`, `Parakeet/` | The model files you downloaded; deleted in Settings › Chat › Dictation |

Transcripts, terminal output and stats are otherwise kept in memory only. Debug builds read test switches from the
environment (`DISPATCH_MOBILE_*`); Release builds compile them out.

**Remove all data** (Settings) deletes every host, key and Keychain item of the app and every file above but the
dictation models; turns background refresh off; and removes delivered notifications and the badge. Appearance, fonts,
the notification switches and Spaces' filter stay, and nothing changes on the hosts. **Remove all data except SSH keys**
does the same but keeps the SSH keys and their Keychain items; host passwords still go.

**Clipboard on the phone.** Programs never read the phone's pasteboard. Programs behind the helper can't write it
either. Only plain SSH shells can write text, and only with **Plain SSH programs can copy** enabled (off by default).
These writes stay on the device.

### Chat reads on the phone

A conversation is opened when you open its thread, for the three threads shown before it, for a watch request about it,
and, while the Agents list shows with the app in the foreground, **for the list's first six rows on hosts connected now,
before you tap one**.

- An open conversation costs the same on the host, tapped or not: the helper reads the transcript's newest page and
  sends it, then the agent's state, new records, open approvals and questions and the queue while it stays open. It
  watches the terminal's screen there for the agent's own prompts
  ([Screen reading](#terminal-content-clipboard-and-links)) and sends the phone what it finds, with its text and choices
  as the screen shows them.
- So for the six rows the host does read their terminals' screens and the phone receives screen-derived prompt text,
  though it attaches none of those terminals.
- The six are let go 10 s after their row leaves the first six or the list leaves the screen, and at once when the app
  goes to the background or the host's connection changes. A thread let go keeps what it read in memory for its next
  opening, at most 8 MiB across threads. That goes with its host, on Remove all data, on low memory and with the app.
- With **Keep history on this iPhone** (Settings › Privacy & data, on by default) what each thread showed is also written to
  `chat-history`, so a chat reads while its host is offline: only what the phone was sent, never fetched for the save.
  Those files are readable only while the phone is unlocked. They go with their host, on Remove all data and when the
  setting is turned off.

**Stats on the phone.** The helper sends them as for the Mac ([What the helper reads](#what-the-helper-reads)); the
phone asks only while that host's stats show, and takes the newest every 15 s in the foreground (2 s while they show, 30
s in Low Power or Low Data Mode), never in the background. It keeps the last answer and 15 minutes of CPU and memory
history per host. Connected hosts stay connected for up to 25 s after the app leaves the foreground. **Disconnect**
leaves the host alone, also after a relaunch, until you connect it again.

### Notifications on the phone

iOS asks for permission once, when you turn on a notification switch or Background refresh, open that screen, or when a
notification would first post.

- With **Background refresh** on (off), roughly every 15 minutes or more, as iOS decides, the app connects to every host
  with Chat and the helper on that needs no prompt (not a Secure Enclave key, an older key behind Face ID, a
  keyboard-interactive login or an untrusted host key), reads the agents' state, disconnects, and posts one notification
  per conversation that newly needs you, finished its turn or lost its agent mid-turn. While the app is open, connected
  hosts notify the same way.
- By default the title is "Dispatch" and the body is the event. **Show message text** adds the tab, host and latest
  message. These can appear on the lock screen; with previews hidden it shows only the event's kind ("An agent needs
  you").
- **Badge app icon** (on) shows the number of conversations waiting for you on the hosts last reached.

### Apple Watch

The watch app ([docs/watch.md](watch.md)) receives no host connection settings, SSH credentials, helper node ids or
helper connection.

- **To the watch**, over WatchConnectivity, the phone sends what its own lists show: host display names, colours and
  states (a connection failure names the host by its display name, not its address, port or user); Agents rows with at
  most 120 characters each of the last message, the current step and what the agent asks (an approval's command); space,
  tab and folder names; each host's latency, CPU, load, memory and disk figures with 15 minutes of CPU; and, for a
  conversation opened on the watch, a page of its transcript (each item at most 1,000 characters).
- **From the watch** come answers, messages, seen marks and "Open on iPhone", which the phone applies as its own.
- **On the watch** two files are kept in its App Group container, shared with its own widget extension only, in data
  protection class C, so the face draws while the watch is locked. `complication.json` holds the needs-you count, the
  newest waiting row's line (at most 120 characters), its host's display name, agent's name and conversation key, and
  the time. `hosts.json` holds, for each host with a CPU reading, its UUID, display name, colour, CPU % and 15 minutes
  of CPU, and the time. A face or Smart Stack slot set to one host keeps that choice in WidgetKit's store.
- **An approval or message sent from the watch rests on the watch's lock** (its passcode and wrist detection), not on
  the phone's Face ID. There is no switch: removing Dispatch from the watch stops it.
- A watch request while the phone app is in the background, also with the phone locked, connects the one host it needs,
  as background refresh does, and disconnects it 60 s after the last request.
- **Mirrored content is not scrubbed for secrets.** An address or credential in a name, preview, approval command or
  transcript can reach the watch, its complication file and its face.

### What the phone does on a host

The helper, its upload, its checks, its limits and what it reads and changes are the Mac's
([the helper on the remote host](#the-helper-on-the-remote-host)). What differs:

- **The grant** has everything the Mac's full features have, with hooks: `agent.events`, `agent.inspect`, `agent.pi`, `agent.pi.configure`, `agent.queue`,
  `agent.side`, `agent.submit`, `agent.version`, `backend.register`, `cancel`, `events`, `file.read`, `file.text`,
  `file.write`, `git.read`, `hooks.configure`, `host.identity`, `input.window`,
  `shell.lifecycle`, `stats.ping`, `stats.processes`, `stats.sample`, `tmux.pane`. The Chat and Files & git switches
  take capabilities out of it; only the **UDP transport** switch (off) adds `udp`. The New host sheet says so in short
  before the first connection, and in full under **What the helper can do**; a test fails if a capability has no words
  there.
- **Commands** run on exec channels without a PTY or `env` requests: the setup, then the helper. Nothing the host sends
  goes into a command. To check that a plain host still answers, the phone runs `:` (the shell's no-op).
- **A helper that cannot start or be used** leaves the connection up as plain SSH, with the reason shown; nothing is
  uploaded or started again until the next connection. What was already placed stays.
- **Servers.** Connecting never starts tmux; **New space** does, and that server keeps running after the phone
  disconnects. Close Space detaches. Close Tab ends at once only verified-idle work or agents whose turn is over;
  anything else only after you confirm.
- **Side conversations** ([above](#side-conversations)) run on the host. A fork can outlive a dropped connection, until
  it is closed or the process that runs it ends. The phone remembers the forks it started while the app runs and asks
  the next connection's helper to close them; one left when the app quits is not closed.
- **Removing a host** on the phone changes nothing on the host. To remove Dispatch from it, see
  [Removing Dispatch](#removing-dispatch).

**Chat switch, per host (on).** Off, the helper runs without `hooks.configure` and every `agent.*` capability: it
installs no hooks, reads no transcripts and drives no agent, and background refresh skips the host. Hooks installed
earlier stay in the agents' config, inert while no Dispatch connection routes them, until
`dispatch-helper uninstall-hooks` removes them.

**Files & git switch, per host (on; a saved host without the choice counts as off).** Off, the helper refuses Git and
general file listings, reads and saves; Chat can still retrieve its own attachments. On:

- Files lists and reads what you open, and for a name search the folders below the shown one (at most 400, never `.git`
  or `node_modules`), only while the app is in the foreground. A file opens with its first 256 KB, the whole on Load
  all.
- Spaces, Files and Commits run the read-only commands of [Git](#git), the sizes of the commits in sight and a
  signed commit you open included, and re-read an
  open repository every 15 s (30 s in Low Power or Low Data Mode). None of them writes to the host.
- The editor and New File save [as on the Mac](#files-you-edit). While a file is edited on screen its version is asked
  every 5 s.
- Share writes the file to the app's temporary folder and deletes it when the sheet closes (what a quit left goes at the
  next launch). Save to Photos asks iOS for add-only access. Ask and Attach to chat store a copy on the host, as any
  [attachment](#attachments).
- Open in Terminal types `cd '<folder>'` and Return into the tab's shell, only while its program is a shell with no
  full-screen program up, and never for a folder whose name holds control characters. For a shell that may not read
  POSIX quotes (fish, nu, pwsh, csh, …) a name with `'` or `\` is refused. The Mac's cd Here and Copy scp Command follow
  the same rule.

Changing either switch sends the full selection to the live helper and can restore only what the login authorized; the
phone reconnects if that fails. Without the helper both are off and disabled.

### Plain SSH on the phone

A host whose **Helper** switch is off (on by default), or whose helper could not be installed, started or used on this
connection, is plain SSH. With the switch off the phone uploads nothing, runs no probe and creates no `~/.dispatch`. On
the host there is only what any SSH client leaves: a session channel per shell tab, with a PTY and no `env` requests,
running your login shell as sshd starts it. Closing the tab, a drop or the app going to the background closes the
channel, and nothing restarts a shell. Such a host has no Chat or agents, and background refresh and the watch leave it
out. Details: [docs/ios.md](ios.md#plain-ssh).
