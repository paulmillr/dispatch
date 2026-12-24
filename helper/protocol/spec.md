# Dispatch's protocol: the rules

What the app, the phone and the helpers hold to when they talk to each other, and why. Code cites a rule by its heading
(spec "Stats"), and the frozen API files (`messages/api/*.json`) quote headings and sentences from here: keep both.

Elsewhere: the wire format (`messages/README.md`), state sync (`state/README.md`), definitions and their versions
(`codegen/README.md`), links, lanes and limits (`helper/bin/README.md`), what someone may rely on for security
(`docs/security.md`, UDP transport), mosh's own protocol (`ssp/spec.md`).

## Mosh

Why there is a UDP protocol, and what every link takes from it.

- **Newest state, not history.** TCP and ssh resend an old update nobody needs before they carry the new one, so on a
  lossy link the current state sits behind a growing queue. We send what a thing is now (a screen, a tree, a list),
  numbered. A later one replaces it, and a lost old one is never sent again.
- **Order counts only inside one stream** (one pane, one chat, one command sequence). A packet missing for one never
  holds up another. A part that arrives early is kept, and only the missing ones are asked for.
- **Input is an append-only list in strict order**, as in mosh. Nothing typed is dropped or reordered.
- **What the user looks at goes first.** Clients say which pane is shown and which has the focus. A bell or an OSC
  notification raises its pane's priority at once. Files go after everything else.
- **The main view first, then everything else**: scrollback fills in behind the screen.
- **Agent state, program status, progress and password input are state**: only the newest is sent. So is the bell: set
  when it happens, cleared by a visit to the tab, and not sent again once the visit is known.
- **Once-only events have a time limit** (a desktop notification, a clipboard copy): we resend those, but only while
  they still matter. Better no copy at all than one that overwrites the clipboard hours later. A newer one of its kind
  takes the place of one still waiting. The API gives each kind its `limit`.
- **Small urgent datagrams go twice when the link loses packets**: little bandwidth, and a much better chance to arrive.
- **UDP gives the ability to change ip easily on client**: the server follows the newest authenticated datagram.
- A datagram is at most 1200 bytes until the path is known to carry more. A larger one splits into packets, and one lost
  packet loses it all.

### Stock mosh

- `dispatch-helper mosh` talks to a stock `mosh-server`, and a helper can serve a stock `mosh-client`.
- mosh is GPL and Dispatch is not. Our mosh code is clean-room: written from `ssp/spec.md` and the RFCs it cites,
  without mosh's source. We can only advertise it as "mosh compatible"
  (<https://mailman.mit.edu/pipermail/mosh-devel/2022-July/001605.html>).

## Phase 2

Rules for the definitions and the encoding.

- When something happened on a link is told as time relative to start of protocol (`mux_pane.activity`,
  `mux_show_params.at`): the two clocks need not agree.
- Versions are append-only: new commands, enum values and fields, nothing removed or renumbered. If we meet a value we
  don't know, we skip it and respond with "not supported" error (`Unsupported`). A missing field takes its default,
  which means "behave as before".
- No protocol hash or version in captures: a protocol change must not invalidate recordings that hold only old commands.
- An error code has the same number on macOS and Linux.
- The host notifies: it sends a state when it opens and when it changes. The client does not poll for it.
- As much as possible is state, so an update can be skipped: with updates 1 and 3 in hand nobody waits for 2.
- Every element carries its size, so a reader skips what a newer writer added.

## Phase 3

- Over ssh the protocol is the same, states and streams. Only resending is left out, since ssh does that.
- A terminal's screen is sampled, not replayed: a flood of output is drawn now and then and never blocks reading.
- Stock mosh switches its prediction off for any app that draws a typed character later than about 50 ms after receiving
  it, which coding agents do. Ours keeps it on for them (`helper/predict/README.md`).

## Pty state machine

- The helper parses a program's output once, into a canonical screen: cells and colors, no cursor moves, no event
  stream.
- Scrollback is the same normalized rows in blocks of at most 16 KiB, compressed with zstd. A user scrolls slower than a
  block decompresses. A row never crosses blocks.
- The bytes of kitty images never sit in the screen's state. It names an image by its hash and the bytes go by the files
  stream, so text and keys go first. The app decides whether to draw it.

## Chat

- A chat is state, the same shapes for every harness. The harness's name is for display.
- Records that are final are frozen, and history is sealed into compressed blocks that never change. The records still
  changing are sent whole, newest only: a stale one is never sent again.
- A tool's output is large, so it goes with the files, behind everything a person waits for.

## Stats

- The host sends its stats unasked, all three reads together (sample, processes, disks). A lost send is never sent
  again: the next replaces it. Without the stats permission none are sent.
- `stats.get` means a stats view opened. It answers with nothing, sends the current stats at once, and sets how often
  the next ones come, by the time since the last `stats.get`: someone who just looked will probably look again.

  | since the last `stats.get` | a send every |
  | --- | --- |
  | under 5 min | 1 s |
  | under 15 min | 10 s |
  | under 1 h | 1 min |
  | longer, or never | 5 min |

- An app that wants the fast rate to stay repeats `stats.get` once a minute.

## helper-local

- `dispatch-helper local` holds everything a client shows: hosts, each host's multiplexers (tmux, herdr, its own ptys),
  and their sessions, windows and panes.
- Each multiplexer's tree is a state of its own, and so is each pane. They need not agree with each other, only with
  themselves.
- Finding tmux `-CC` and herdr in a pane happens in the helper.

## Protocol

- The helper handles all ptys and the app receives only its protocol. So "local to tmux" and "local to host to tmux" are
  one piece of logic, in one place.
- App to helper and helper to helper speak the same protocol.
- The helper has a C entry (extern "C"), required for iOS, where an app cannot start processes. There it runs inside the
  app over the same envelopes, built without local ptys (the `local` feature).
- On a Mac the helper opens hosts with the system's `ssh`. On iOS it calls the app's Swift ssh engine through callbacks.
- Swift does not implement captures. Its own I/O goes to the helper as protocol rows, and the helper writes every
  capture.
- git, files and the rest are typed commands and values, not argument lists.

## Ranges/sets

- One type for every set of positions (chunks held, packets received, what to send again). It is written as gaps from
  the previous position: runs when dense, a bit mask when sparse, a list when very sparse. The set or its complement
  goes, whichever is smaller (`messages/src/ranges.rs`).
- One such set is both the acknowledgment and the request for what is missing.

## Timings

A packet's size and moment leak what the user does, even encrypted: keystrokes can be read off their timing.

- A datagram that is not full is padded, after compression and before encryption, to the next multiple of 128 bytes.
  That costs about 10%; steps of 64 would cost 5% and tell more.
- The padding is a keystream of its own, not zeros, so an observer does not know part of the plaintext.
- While a pane has echo off (a password), its input goes on a fixed 20 ms tick, with cover packets between the keys and
  for a while after. The pane's state says so, so remote panes are covered like local ones.

## Protocols

- **Priority**, on every link, pipes included: keystrokes, commands, notifications, pty and mux state, files. Nothing
  goes from a queue while one above it holds something. The queues are for all terminals together, not per pty, so a
  flooding pane cannot hold up another's keys.
- **Resending, encryption and compression are for UDP only.** ssh resends and encrypts, and a local pipe needs neither.
- **UDP** has mosh's outer layer (`ssp/README.md`) with zstd instead of zlib.
- **Helper to helper without UDP**: `dispatch-helper local` on the host, over ssh's channel. With UDP: connect via ssh,
  start the helper there, then connect to it over UDP.
- **Stock mosh carries only the terminal.** Commands, files and the rest stay on the ssh connection.
- **`dispatch-helper ssh` and `mosh`** find the helper whose pane they run in, inside tmux too. When they are not
  interactive (scripts, git, scp) they become the plain program.
- A reader skips a kind, field or value it does not know, and the link goes on.

## Server over server

- A host's UDP server is the helper that runs its terminals. It outlives the ssh that started it, so a client that lost
  the network, for any time up to the idle limit, comes back to the same session.
- It ends when its viewer says bye, 60 s after start if no viewer reached it, on SIGTERM or SIGHUP, or after the idle
  limit without an authenticated datagram. The limit is 24 h unless `MOSH_SERVER_NETWORK_TMOUT` (the app's setting) says
  otherwise. Without one, a client that died offline would leave a UDP port open for good.
- A client that lost contact asks again over ssh (`udp.open`) and gets the same server under a new epoch.
- Several clients may use one helper at once (two tabs, a Mac and a phone). Each has a login of its own.
- UDP may not work: the ssh command goes over several hops, or a firewall blocks the port. We gracefully degrade to ssh.
- A viewer sends only to the address its own ssh reached and never follows its host to another. (Our mosh client does
  look a silent server's name up again: `ssp/README.md`, Server roaming.)

## State machines

- **We push only what the receiver doesn't already have, never a pull.** An object's next state waits until the receiver
  took the last one, and is then made from what is current.
- An unreachable state fails, loudly. What a peer sends is never trusted to be possible: an impossible value ends the
  link with an error, and is not clamped.
- A state in chunks is a hash tree, and it is complete only when its root is the sender's. The receiver then asks for
  just the chunks that differ (`state/README.md`).
- Two clients typing into one pane see the pane's state, not each other's keys.

## Small things

- `permission.set` replaces the whole grant and answers with what applies. A withdrawal takes effect at once. The opener
  sets the ceiling, and a takeover narrows it to what both grants allow.
- **Last one wins**, and a newer one replaces one still waiting: rename, move, resize, dividers, zoom, scroll position,
  shown, focus, queue order and edits, model with effort, fast, settings.
- **No toggles.** A command says the value it wants (fast on, fast off), so a repeat or a race never does the opposite.
- With mouse reporting on, the wheel is a key for the program, not a scroll.
- Showing a pane sends its state at once. Hidden panes still send updates when something changed, but with reduced rate,
  by the table in Stats, so a tab opens on a recent screen, not on "loading".
- A program is told it has the focus only while the user is in it: Claude Code behaves differently when it is idle.
- The backends and the chat list are states too, sent whole.

## How protocol works?

- A command waits for its result and can be cancelled. When it is cancelled and the other side still answers, the answer
  is ignored. A notification expects none.
- The app's whole surface is `call`, `onNotify` and `serve` (what the helper asks the app, an ssh password for example).
  The state machines live in the helper.
- Captures record at this level, so a replay feeds the same calls and notifications.

## Files stream

- A file is a state in chunks and its actual state is on disk. When it changed, only the chunks that differ are sent.
- A host starts streaming without waiting for an ack. Lost or broken chunks are asked for again.
- `files.read` answers with the path of a copy in the helper's cache, and reports progress meanwhile. Once the app
  releases the copy (shown, used, copied) the cache may drop it.
- A directory listing is a tree of state machines: it names its children by path and is synced recursively, as rsync
  does. Multiplexers and chats work the same way.

## Parts

- All parts are self contained (pty, mux, chat, files, git, ...) and don't wait on each other. Each has its own commands
  and notifications.
- Captures hold streams of what one process read and wrote: we capture raw system io, we capture raw datagrams, and the
  link's envelopes in parsed form. Streams are ordered only within themselves.
- The app's System calls travel as rows of the `system` part, so a capture holds the app's side of a run too.

## helper interfaces

- `dispatch-helper local` serves the app (pipes or the C entry) or another helper. It has `ssh.open`, which runs
  `dispatch-helper local` on a host whose permission allows it.
- On ssh's channel an environment variable asks that helper for its heartbeat: how many bytes it received. This allows
  pacing and priorities, since what waits stays in the sender's queues, not in ssh's buffers.
- With UDP allowed, `udp.open` returns encryption key, forks and starts local as udp server, so it is not killed when
  ssh is closed. Its discovery socket in the host's `~/.dispatch` lets a later `udp.open` find it.
- `dispatch-helper ssh` opens a socket when it starts, then works as plain interactive ssh. `dispatch-helper local`
  detects it and talks through that socket, not the pty. Another tmux client on that pane still sees plain ssh.
- It needs the socket because, inside tmux, it may outlive the app and the local helper, which then reconnect to it.
- A typed login is one process: its pane's own.

## Replays

How to use them: `docs/replay.md`.

- A capture is started by an environment variable, before any I/O at all.
- A helper replay gives the recorded I/O back and checks that the helper returns exactly what it returned. In an app
  replay the recorded helper answers the app, with no I/O.
- A helper that replays every capture has not changed for the app. That makes work on its speed, memory or size safe
  without an hour of live tests.

## Low-power mode

- The app says it is in low-power mode (`local.power`), and the helper and its hosts double every background period.
  What the user does is never delayed.

## Testbed metrics

- `helper/bed` measures a link under loss, delay and reordering.
- rtt: we estimate rtt in bg, from normal traffic, with a ping only when nothing else goes.
- `local.links` gives each link's round trip, loss, queue and MTU for a debug view. It answers only when asked with its
  debug flag, and nothing runs in the background for it.

## Delivery and shared rules

- The receiver of an ordered stream keeps every byte it acknowledged until it delivers it. Past its memory limit it ends
  the link and drops nothing.
- A large notification goes in fragments and is published only whole. A retry never extends the receiver's first
  deadline.
- An answer in a form is matched by its question's id: two questions may show the same text. A relay drops a malformed
  form and keeps the rest of the host's update.
