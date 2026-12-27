# dispatch-helper

Dispatch's helper: the terminals, multiplexers, agent chats, files, git and statistics of one machine, behind one link
of envelopes. The app runs it as a process (`dispatch-helper local`) or links it (iPhone, `helper/linked`); a helper
runs another one on each SSH host. What it reads, writes and sends is in `docs/security.md`.

## What it is built from

`helper/term` (screens), `helper/multiplexers` (tmux and native panes), `helper/predict` (local echo),
`helper/udp` and `helper/protocol/ssp` (datagrams), `helper/protocol/state` (states in pieces over UDP),
`helper/plugins/*`, `helper/chat-core` and `helper/files-native`. No package comes from a registry, for tests either.

The Cargo feature `local` (default) is everything that starts processes. Without it (the iPhone's linked helper) there
is no OpenSSH and no local terminal: a part only rebuilds what hosts send, and answers route-0 calls `Unsupported`.

## Use

- `dispatch-helper local`: the app's surface over standard input and output (`surface.rs`): call, cancel, result and
  notify, each with its route. A call on route 0 goes to its part; one on a host's route goes to that host. A part
  this helper does not serve is answered `Unsupported`. The C entry (`dispatch_helper_open/send/close`, declared in
  `helper/protocol/swift/Sources/CDispatchHelper`) runs the same loop in the app's process.
- `dispatch-helper udp`: the server that `udp.open` starts. It gets its bound socket on standard input and its key in
  the environment, and runs detached, so it outlives the ssh that asked for it.
- `dispatch-helper ssh [--ssh=CMD] [--server=PATH] [--pipe|--udp] [--plain] [SSH OPTIONS] HOST`: draws a pane of the
  host's helper in this terminal. In a pane of a `local`, that `local` finds it by the pane's process, connects to its
  socket (`~/.dispatch/run/PID/ssh.sock`) and shares the host's route. It outlives that `local` in a multiplexer's
  pane.
- `dispatch-helper mosh [MOSH OPTIONS] HOST`: the same over stock mosh; options it does not take run the installed
  mosh.
- Run by the helper itself or by its shells: `launch KEY ARGS` (also under the names in `assemble.rs` `TYPED`), `hook
  KEY [ENDPOINT]`, `exec`, `tmux`, `askpass`, `mosh-view`, `mosh-client`, `stats-worker`, `stats-record`, `queue-drain`, `isolate`,
  `uninstall`, `uninstall-hooks`.
- `queue-drain` (`drain.rs`) sends the host's stored chat messages while no app has their chats open, until none is left.
- `stats-record` (`stats/recorder.rs`) keeps the machine's last 15 minutes of CPU, memory and disk for `stats.history`, in
  memory, one process for an account. A helper whose client may read stats starts it and once an hour says it is still
  wanted; it outlives them, and ends a day after the last word. It never starts from a capture or a replay, nor from a
  helper whose HOME is not the account's own, a test's: `DISPATCH_STATS_RECORDER=1` starts it there too.

### Parts

Each part (`src/parts/`, registered in `parts.rs`) serves its own commands and sends its own notifications: `pty`,
`mux`, `files`, `git`, `chat`, `stats`, `ssh`, `udp`, `local` (settings), `permission`, `system` (the app's own
recorded I/O) and `mosh`. The definitions are `helper/protocol/messages/api/<N>.json`. An item's failure ends that
item, never the helper (`parts.rs` `Part`). What a host sends on its route passes through its part (`Part::heard`)
before the app gets it.

### Send order

What waits to be sent waits in the helper, by class (`surface::Class`), on every link and both ways: keys, commands
and results, notifications, screens and trees, files. The highest class goes first and each class keeps its order,
with one set of queues for all terminals. Bytes already written cannot be overtaken, so a stream is given only as much
as its pace allows.

A whole value (a screen, the tree, a chat's list, listing, records and catalog) takes the place of its waiting older
version. On a paced link the next one waits while the last is in flight. Without this a fast chat reply queued every
copy of itself ahead of the shells (`tests/process/neighbours.rs`).

### Hosts over ssh

- `ssh.open` puts the bundled helper for the host's platform in the host's `~/.dispatch/bin/versions/<sha256>/`,
  unless an identical copy is there, and runs its `local` on ssh's channel (`bootstrap.rs`, `relay.rs`). When that
  folder cannot run programs and the grant installs no hooks, it uses
  `$XDG_RUNTIME_DIR/dispatch/bin/versions/<sha256>/`. Calls on the route go there with the route rewritten to 0.
- The setup's steps, the greeting included, share 60 s after the login. An upload does not count against that: it
  fails when ssh takes none of it for 25 s, and is tried once more.
- Both ends of that channel say how many bytes they received (`ssh.received`, asked for with
  `DISPATCH_HELPER_HEARTBEAT`), and each paces by the other's count, with at most about 10 ms of queue at the
  bottleneck. A keystroke then waits about one round trip, not behind a full buffer. An idle link says nothing, and
  silence never means the link is dead: its transport decides that.
- UDP: unless `pipe` is true, the relay calls the host's `udp.open` and sends to the address this side's ssh reached,
  never one the host names. Once datagrams went both ways, the route moves to UDP and ssh's channel is let go. When
  none did within 3 s (longer when getting there took longer), the server is closed and the route stays on the
  channel, `udp blocked`. Through a ProxyJump or ProxyCommand the host has no address: `multi-hop`, by design.
- `DISPATCH_TRANSPORT` is read at each helper start. `auto` (or unset): as above. `ssh`: never UDP. `udp` (tests, the
  bed): UDP is required, so anything that would leave the host on ssh's channel is an error, except multi-hop. Set, it
  is passed to every shell the helper creates; unset, a shell keeps its own environment's.
- `ssh.close` closes a host. A host that ends is `ssh.ended`, and its calls in flight end `lost`.

### The UDP server

- `udp.open` starts one or finds the running one, through a private socket in `~/.dispatch`: `u<N>` beside
  `u<N>.owner` for an app that names itself, `udp.sock` otherwise, serialized by `udp.lock`. The answer is its port,
  key and a fresh epoch, never an address. The epoch's first authenticated datagram replaces the previous connection
  over the same terminals; datagrams of older epochs are refused.
- It ends on its viewer's bye, on a signal, after 60 s when no viewer ever came, and after 24 h without authenticated
  traffic (`udp.open`'s `network_timeout` changes that). `udp.close` ends only the newest offer, and only one no
  viewer reached. A viewer silent for 20 s counts as absent: the server samples nothing until it is heard again.
- It listens where the host's ssh connection arrived (`SSH_CONNECTION`), on every address when that is unknown;
  `DISPATCH_PROTOCOL_UDP_BIND` and `DISPATCH_PROTOCOL_UDP_PORT` override it.

### Over UDP

The rules and the reasons for them are the header of `udp.rs`:

- Calls, cancels and results are ordered per route, part and object, and sent again until acknowledged. A missing
  packet for one object never stops another.
- Other notifications go once: a part whose state must arrive repeats it itself (`helper/protocol/state`). A
  notification with a lifetime (a clipboard copy, a desktop notification) is sent again until the lifetime ends, then
  dropped: late is worse than never. One larger than a datagram goes in fragments of its own.
- The first datagram of a large envelope goes at once and the rest at the pace of bulk data, so typing during an
  upload is echoed in about a round trip. The price is a slower start for short large transfers on fast paths.
- Chat's and git's state pieces wait for that pace too, after the screens and before files.

A capture build records every link: `helper/captures/README.md`, "Helper link recording".

### Chats (`chat.rs`, `parts/chat.rs`)

A record can continue an item: a tool's call and its result are two records under one id, and a transcript is resent
whole. `chat.rs` merges them into items, so the app needs no rule per agent.

Each changed value goes whole to the app or over ssh, and in recoverable pieces over UDP. An open chat's records, and
a tool's text, of 16 KiB or more are paced (`PACE`): after a value of B bytes the next waits B / 256 KiB/s, at most a
second, and the changes made meanwhile go together. Otherwise a long reply streamed fast sends itself whole at every
delta (a 150 KB Pi reply: 181 MB) and holds up every terminal and chat of that host. Shorter values go at once.

### Read cache (`parts/files/cache.rs`)

`Cache::begin(app, spec)` returns a leased, complete path or a `Writer` for a partial download. At most 32 writers
with 64 GiB of declared size run at once.

- A dropped writer records how far its file is contiguous. Reopening truncates to that prefix and goes on from there.
- `finish` verifies the tree root, and the full digest when the source said one, before publishing. A cache hit is
  verified again.
- OS locks protect writers and leased files between processes. Release a ticket with `release(app, id)`, and copy a
  file out of the cache before sharing it outside the app.
- `clean()` removes unlocked partials after 24 hours without use and evicts unleased files, least recently used first.
  With retention off, partial downloads keep a limit of their own, 512 MiB.

### SSH transports (`ssh.rs`)

`Transport::exec(command)` is a cancellable future of one connection and exec channel. A `Channel` has nonblocking
input and output `File`s and a `Lease`, which reports the exit and the first 64 KiB of diagnostics. Closing or
dropping the lease cancels that exec; an OpenSSH process is reaped before completion is published. `Channel::finish()`
sends input EOF and keeps replies and status readable.

`OpenSsh` leaves configuration, authentication, host keys and jumps to OpenSSH. Cancelling sends SIGTERM, then kills
after the grace. Exit 255 counts as a lost transport, since OpenSSH cannot tell it from a remote exit 255. The
in-process transport is the adjacent [`ssh` crate](../ssh/README.md).

### Configuration roots (`config.rs`)

`config::resolve` picks an agent's hook directory from the helper's and the agent's captured environments. It reads no
ambient environment and no configuration file. Nanocodex has no root, which differs from a failed resolution. Use the
same result for the audit, the install and the status, and keep path bytes as they are.

### Path and diagnostics

- **MTU** (`ssp::mtu::Mtu`): starts at 1200 bytes and raises only on the acknowledgment of a padded probe; each size
  is tried three times, and a finished search resumes after ten minutes. The socket disables IP fragmentation. Three
  ordinary large datagrams lost in a row, or an authenticated address change, start again from the base.
- **Loss** (`udp/src/flight.rs`): a datagram is lost once three later ones were acknowledged, once one 9/8 of a round
  trip later was, or at a probe timeout, which doubles up to 1 s (or the path's own timeout when that is longer). A
  late acknowledgment still counts and takes the loss back.
- **Acks** (`udp/src/conn.rs`, `set.rs`): an ack lists the numbers the peer may not know of yet, each in at most eight
  acks. An ack never asks for an ack: that ping would measure the download's queue and slow the next upload.
- **`local.power`** sets one background factor (2 or 1) for this helper and its hosts: stats, git rereads, hidden
  panes, heartbeats and probes wait longer; an action of the user never does.
- **`local.output`** is Slow connection mode, which no app turns on (the Mac had a setting for it). A view whose newest state has waited for a round trip and 250 ms holds
  its pane: a native terminal is not read, a tmux pane is paused and captured again when it continues; keys still go
  in. Hosts hear of the mode only once it
  was on.
- **`local.links { debug: true }`** returns each route's measured round trip, loss, delivery rate, bytes in flight and
  MTU; without the flag it is `Unsupported`. `lost_unreliable` counts notifications that were never sent again, not
  lost information.

## Tests

`cargo test` from `helper/`; the runners are in `test/README.md`, "Helper Rust suites".

- **A test's helper never writes the account's own home.** With `DISPATCH_TEST_ROOT` set (`.cargo/config.toml`, the
  process tests, `test/xcode.py`, the iPhone fixtures) its home is its `HOME` when that is a scratch folder, else the
  root's `home` (`process::home`, `process::home_variable`). Every agent settings write is checked
  (`process::contained`): outside the root, that scratch `HOME`, `DISPATCH_FILE_TEST_ROOT` and `TMPDIR` it is refused
  and logged. Without this an XCTest run wrote hooks naming a scratch helper into the user's own
  `~/.codex/hooks.json`.
- **On a Mac:** a pane's explicit command is one program (`exec -l <command>`), so a test's shell script goes through
  `/bin/sh -c`. Darwin shows no environment of a platform binary (`/bin/sh`, `/usr/bin/ssh`) and kills a copy of one,
  so a test whose helper reads its agent's environment runs a stand-in (`process::stand_in`, or a program built with
  `/usr/bin/cc`). Loopback delivers a datagram a moment after its send, so UDP tests wait for it. Linux-only tests are
  ignored with the reason in the output.
- `src/parts/files/stream.lifecycle.test.rs` uses this file as test data: edit it freely, but do not move it.

## Limits

- **Calls.** 16,384 unanswered calls of the app, 4,096 on each host route, and 8,192 open objects. A call past its
  bound is answered `busy` before it runs. Cancels are always admitted, so a full client can release its work.
- **Size.** Nothing larger than 12,000,013 bytes is sent. A larger result becomes a `too_large:` error; a larger
  notification becomes its object's error, or its value told as absent. Only pushes no one waits for are dropped, and
  logged.
- **SSH setup** stops when a line or the output passes 64 KiB, and checks cancellation while output arrives.
- **UDP discovery** serves 64 connections, plus one refusal. Under pressure unfinished requests expire after 60 s
  without traffic; trickled bytes do not extend that.
- **Archives.** Two packs or 64 GiB per client, eight or 128 GiB per helper; one pack runs at a time, and an idle
  archive expires after ten minutes. Unpacking requires the kinds, the entry count and the byte count the packer
  reported, and refuses absolute or parent-relative link targets, unknown or repeated pax fields, and pax records over
  9 KiB.
- **Terminals** have at most 262,144 cells and 4,096 per side; a viewer refuses a larger host state. One tmux control
  client holds at most 2,097,152 cells over its panes, counted at 132 columns or wider because a program can switch to
  that. A native terminal is refused ("too many terminals are open here") unless 1,024 node ids stay free after it.
- **Chat.** A history block expands to at most 16 MiB; a tool's output or diff is cut at 8 MiB with a last line saying
  so. A host's listing past 1,000 queued messages is refused. The queue's worker takes 256 jobs at once; a stored
  queue record of more than 50 items is read as corrupt, and nothing is deleted.
- **One item's failure is that item's.** A watch that cannot be set, a worker or thread the system refuses, a process
  table that cannot be read: each is logged once and retried later, or fails only its own call, view or chat.
- **A stock mosh view** that ends, however it ends, closes alone. A close that takes more than 5 s is abandoned, and
  `mosh.open` is refused while a view is still ending.
- **The relay** forgets an app's object when its close is answered and drops a later notification for it.
- **One viewer per UDP server.** Apps with distinct identities get separate servers on a host. These can share a tmux
  session, but not native terminals.
