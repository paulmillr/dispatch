# dispatch-protocol-mux

The multiplexer state machine for Dispatch's network protocol: one model of backends, sessions, windows and panes for
tmux, herdr and a plain pty ("native"), the adapters that turn each multiplexer's traffic into that model and model
commands into its traffic, the tree's changes as self-contained units with their bytes, and a replica that shows a
tree the model had from units arriving late, out of order, twice or never. Pure: no sockets, processes or clocks. No
dependencies. Stable Rust (edition 2024).

```rust
let mut model = Model::new();
let server = Backend { kind: "tmux".into(), label: "tmux".into(), ..Backend::default() };
let backend = model.backend(&identity, server);   // the host's name for the server, stable across reconnects
let mut tmux = Tmux::new(true, backend);          // drives: subscribes, asks for snapshots
tmux.start(&mut model, &mut out);                 // `out`: lines to write to `tmux -C`
tmux.receive(&mut model, Channel::Control, line, &mut out)?;
model.commit();                                   // one step: a version
let units = model.changes(acked_version);         // send these (the root's unit, the frame, first)
unit.encode(&mut bytes);                          // and back: Unit::decode(&bytes) -> Option<(Unit, usize)>
let mut replica = Replica::new();                 // the receiving side
for unit in units { replica.apply(unit); }        // any subset, any order
let shown = replica.snapshot();                   // always a tree the model had
let events = model.events();                      // pane output, sizes, closes: for the term crate
```

Not here: terminal emulation (the term crate gets this crate's pane events), datagrams and their compression,
transport priorities, starting or connecting to multiplexers.

## Model

- Nodes have u16 ids handed out by the model (0 is the root), and a key: the node's name where it lives, given at
  creation, never changed, unique within its backend, the same across reconnects (ids are not). Kinds: root ->
  backends -> sessions -> windows -> panes.
  - root: backends, the one in front.
  - backend: a multiplexer the host runs or reaches (a tmux server, a herdr server, plain ptys): which kind, label,
    whether it runs outside the host's own, its sessions, the focused one. Its key is its identity as the host knows
    it; the host makes it (`Model::backend`), adapters fill it (the session clients of one tmux server share one).
  - session: name, windows in order, the active window, the clients attached (as the multiplexer reports them).
  - window: name, active pane, zoom, flags, layout (a tree of rectangles; splits side by side or stacked; leaves
    are panes), whether renamed (named by someone, not by the multiplexer after its program: tmux `automatic-rename`
    off, herdr a label other than its number). What shows: `Window::visible()` (zoomed: the active pane over the
    whole window).
  - pane: title, command, directory, terminal device (as the multiplexer names it: tmux `#{pane_tty}`), terminal
    size, flags, and its agent: typed like the app's program status (state idle / working / blocked / done / error,
    or unknown when the multiplexer sees an agent but not its state; what a blocked agent waits for: permission,
    question, auth; progress; the agent's name; a message), and its chat: the object the host names the agent session
    bound in it by (none when no session is bound).
  - sessions, windows and panes: `detached`, a node the app dismissed and the multiplexer keeps (the host sets it, as
    set: a node shows when neither it nor a container above it is detached).
- Keys: tmux `$1`, `$1:@2`, `$1:%3` (windows and panes within their session, as a window linked into two sessions
  is in each); herdr its own (`w1`, `w1:t3`, terminal ids); native the caller's name for the pty, with `/window` and
  `/session` for its containers. The helper's tmux keys are the backend's key, `:`, the node's.
- Structure lives in containers (a backend's session list, a session's window list, a window's layout). A node's parent is derived from
  them: a child a container takes moves out of its old container in the same step; a child no container holds is
  kept, out of view, until it is placed again or removed.
- Flags: `ACTIVITY` (output while the pane was not shown), `BELL`, `ATTENTION` (a notification a caller saw in the
  pane's output, via `Model::alert`). Agents report through the pane's agent, not flags.

## Versions and units

The same shape as helper/term: `changes(v)`, a replica, a snapshot.

- Edits are staged; `Model::commit` makes them one step (u32 version) and stamps every node whose unit changed.
  Adapters only stage: the caller commits, e.g. after each read, so the middle of a read is never published.
- A unit is a node's key, its body and the exact version of each child it lists (`Unit { id, version, key, body,
versions }`). So the root's unit at a version is the frame: it names its backends' units, they name their
  sessions', the sessions their windows', the windows their panes'; the root's version is the tree's. A node's version changes when its body changes, when a child's
  version changes (so every change reaches the root), and when it comes into the tree, with everything under it. A
  node that moves inside the tree keeps its version (its old and new containers change).
- `Model::changes(since)` is every unit of the tree newer than `since`, each before its children (the root first;
  nothing when the tree did not change). `Model::snapshot()` is the whole tree (`Snapshot { version, nodes }`). Nodes
  no container holds stay in the model, out of the tree, and are not sent; one placed again comes with a new version.
- `Replica`: `apply(unit) -> bool` (whether a newer tree shows now), `version()`, `snapshot()`. It stores units as
  they come and shows the newest root whose units it holds, transitively, at exactly the versions named, and only if
  they make a tree (each child of a kind its container holds, no node twice). So it shows only trees the model had,
  never goes back to an older one, and with every unit of a change set from what it shows reaches the model's tree.
  A unit no newer than the tree shown is never needed (a node that left the tree comes back at a new version), so
  it keeps the tree shown and newer units only.
- Bytes (`Unit::encode`, `Unit::decode`): id, version, key, a byte with the format and the kind
  (`Unit::FORMAT << 3 | kind`; a decoder reads only its own format: now 2, the encoding before panes' chats was 1,
  before keys and backends 0), the body, the children's versions as distances back from the unit's own. LEB128 numbers, text as length and
  UTF-8, an optional id as 0 or id + 1, flags as 0 or 1, layouts as rectangles and leaves or splits. A unit is read
  on its own and delimits itself; decoding never panics (random bytes, every cut of every unit tested).
- The definitions' frames (`frames::write`, `frames::read`): units as helper/protocol/messages' root, backend, session,
  window and pane units of the tree (object 0, namespace node), nodes by the ids a closure gives (a host publishes its
  own), for a protocol that carries the definitions' frames (helper/bin's `tree.watch`). Fields the model lacks
  (splits' weights, directories of sessions and windows, a pane's activity time and device, an agent's summary) are
  left out. Every recorded fixture's units survive them (`History::record`).
- Cost (`benches/decode.bench.rs`, before compression): a change sends the changed nodes and the containers above
  them (with the backend and the root), so it grows with the tree's depth and fan-out, not its size. A flat frame
  naming every node's (id, version) in runs was measured too: smaller on the recordings' small trees, but once
  versions spread out it grows with the tree (2.5 kB for 1022 nodes, past a 1200 byte datagram). Keys, the backend
  level and terminal devices cost about 55 bytes a change on the recordings (before: 62-76 for tmux, 73 for herdr):

| per change                                              | trees | nodes | as sent: median / max | flat frame: median / max | whole tree | largest unit |
| ------------------------------------------------------- | ----- | ----- | --------------------- | ------------------------ | ---------- | ------------ |
| tmux-control                                            | 159   | 11    | 131 / 229             | 67 / 149                 | 370        | 54           |
| tmux-layouts                                            | 43    | 13    | 121 / 320             | 69 / 197                 | 405        | 45           |
| tmux-session                                            | 38    | 8     | 118 / 236             | 57 / 193                 | 236        | 45           |
| herdr-moves                                             | 23    | 10    | 129 / 145             | 82 / 124                 | 318        | 61           |
| herdr-agents                                            | 7     | 5     | 120 / 120             | 61 / 61                  | 120        | 53           |
| 20 sessions x 10 windows x 4 panes, retitled 2000 times | 2001  | 1022  | 269 / 276             | 2483 / 2846              | 41102      | 113          |

A change set larger than a datagram (a new receiver's whole tree) is units a protocol packs into several; a unit
is not split, and is above 1200 bytes only for extreme content (a title of a kilobyte, a session of some 300
windows). A backend's key is in every change: a host that names backends briefly (a hash of the server's identity
rather than the identity) saves its length each time.

- Events for the term crate, in the order things happened (not at commit): `Output(pane, bytes)`,
  `Resized(pane, cols, rows)` (the size the pane's output is drawn for), `Closed(pane)`.
- Hints for a protocol's priorities (not synchronized): `Model::hint(pane)` gives focused (on the multiplexer's
  focus chain), shown (the union reported with `Model::show(panes)`), viewed (the latest explicit visit, caller's
  clock), flags and the agent's state (a protocol may raise priority on any change from idle; the app decides what to
  show from the typed agent). `show` changes visibility only; restoring or repeating a union clears nothing.
  `Model::visit(pane, now)` records focus/input and clears `ACTIVITY` and `BELL`, leaving `ATTENTION`.
  Visibility suppresses new activity, but bells and notifications still arrive on shown panes. Shared hosts keep
  each viewer's visit clocks outside the model. `view(panes, now)` remains an explicit single-viewer convenience
  that shows and visits the panes, recording the departure time of its formerly shown panes.

## Adapters

One shape (`Adapter`): `receive(channel, data)` for what the multiplexer sent, `sent(channel, line)` for lines
someone else wrote to it, `command(Command)`, `start`; output is a list of `Out`: `Write(channel, bytes)`,
`Open { pane, target, cols, rows }`, `Close(pane)`, `Resize { pane, cols, rows }`. Each adapter drives (sends its
own subscriptions and snapshot queries, one snapshot at a time) or observes (someone else drives, as when the app
runs `tmux -CC` in a terminal). Line protocols take one line per `receive` (cut with `Lines`, one per connection).

- `Tmux`: one control client is one session, in the backend it was given. `%output` goes to its pane; notifications that carry state
  (`%layout-change`, `%window-renamed`, `%window-pane-changed`, `%session-window-changed`, `%window-close`,
  `%session-changed`, `%subscription-changed`, ...) apply at once; replies are matched in order to the commands sent
  (after a failing command tmux skips the rest of its line) and read by field name from the command's format, so
  any client's `list-windows`/`list-panes`/`display-message`/`list-clients` queries and subscriptions are understood.
  The DCS line of `tmux -CC` (re)starts it; `start` does for `tmux -C`. Over a pty a line ends in `\r\n`, sometimes
  `\r\r\n`: every trailing `\r` goes. Its own queries ask `#{automatic-rename}` (renamed) and `#{pane_tty}` too, and
  its window subscription follows `#{automatic-rename}`.
  `%window-close` keeps a window still linked to the session and refreshes; only `%unlinked-window-close` removes it.
  Window lists targeting the current session by ID or exact name are its snapshots. Another session's replies are
  ignored; filtered lists and formats without window IDs never remove windows missing from their reply.
  A removed window releases its panes: `join-pane` can close the source window before reporting the pane in its
  destination. Only a complete pane list removes pane identities; a source ending removes all its remaining nodes.
  Notifications before the initial session binding wait until their immutable keys can include that session.
  Pane width and height are terminal dimensions, independent of the layout rectangle: pane-status rows and
  scrollbars can consume part of that rectangle. Explicit pane dimensions take precedence over layout estimates;
  queries and subscriptions follow both dimensions, and layout changes request a coalesced refresh.
- `Herdr`: every request line is its own API connection; replies and events come back on the control channel. A
  `session_snapshot` is the whole state (workspaces -> sessions in its backend, tabs -> windows, panes keyed by
  terminal id, which survives moves; a tab is renamed when its label is not its number among its workspace's tabs,
  as herdr labels new ones). An `events.subscribe` line keeps its connection open and replaces the previous one. Pane output
  needs `Attach`: herdr streams one terminal per attached client (`terminal.frame` lines) and resizes it to that
  client's size; `Detach` ends it. Agents come from the snapshot's panes: `agent_status`, the agent's name
  (`display_agent` or `agent`) and the label herdr shows for that state (`state_labels`) as the message; herdr has
  no blocked kind or progress. The recordings only ever carry `agent` (codex, claude, pi) and `agent_status`
  (unknown, idle, working, blocked).
  `herdr::drive::Driver` drives read-only observation through public API jobs and native socket effects. Every pane
  is discovered automatically. A shown pane uses the checked released client protocol:19(Herdr0.8.0) or22
  (Herdr0.9.0–0.9.5), with an exact Welcome check. Protocol20 belongs to unreleased source and is unsupported.
  Unknown versions and native failures announce their reason and use public `pane.read` (`source: visible`,
  `format: ansi`). Hidden panes use public reads with either version. Reads have a one-second minimum interval;
  the caller can set each pane's longer policy interval. Polling does not depend on revision: ordinary output can
  leave that revision unchanged. Identical public text is suppressed. Native rendering and public reads preserve
  source-owned grid dimensions and never take input ownership or resize the server. Rendered output does not
  contain the program's original byte stream, bells or input-mode state; agent state comes through API events.
- `Native`: one pty is one session, window and pane, named after the caller's name for it; data is any chunk of pty
  output.

Commands: `Create { parent }` (a session when the parent is a backend: herdr only, a tmux control client has one),
`Split { pane, axis }`, `Focus`, `Resize { id, cols, rows }`, `Close`, `Rename`,
`Input { pane, bytes }`, `Attach`, `Detach`. Sizes and focus are what the multiplexer reports back (several clients
can share a session; tmux and herdr decide sizes), commands only ask.

### Source effects and completions

`control::State<T, E>` owns the model and stages typed host effects and caller completions. `commit()` returns the
tree version, terminal events, effects and confirmed results together; publish the state before forwarding results.
`control::Writes<T>` handles bounded short writes without crediting unwritten bytes. These primitives perform no IO.

Create `herdr::drive::Driver` with an opaque source capability and backend id, borrowing that shared state. The
host executes returned `drive::Host` and `watch::Host` effects. Each API job owns a private JSON-line connection;
report its lines and exactly one `Finished`. Native connections return opaque resource handles. Write effects
borrow their current bytes through `Driver::data(watch, token)`; report actual progress, blocking or failure.
The host returns close results only after release, and delivers scheduled wakes with its monotonic clock.

After updating the model's aggregate `show` union, send `Refresh`; use `Interval` for per-pane public-read policy.
Metadata or visibility changes retire the old observation before replacing it, carrying the public-read floor
across replacements. Late IO results settle their original lifetime and cannot write to a replacement pane.
`End` removes this source's model nodes and cancels its jobs; retain it until `settled()` confirms every outstanding
job and resource is released. Unknown/duplicate result tokens, wrong result kinds and exhausted counters assert.
API failures announce the complete error, preserve committed state and schedule recovery without a retry loop.

The same `Driver<T>` accepts `rename(call, node, name, map, state)` for its sessions, windows and panes. `map` is a
pure function that wraps `Result<(), control::Failure>` in the root's result type `T`; read-only callers can keep
the default unit type. Call ids belong to the root and must never be reused. Labels follow Herdr's policy:
nonempty, at most 256 UTF-8 bytes, with no control characters.

Accepted renames run in order, one at a time. Each validates its correlated native reply, then waits for a snapshot
requested after that reply. An older in-flight snapshot cannot confirm the command. The completion carries the
committed model version, including for validation failures or unchanged state. Offering an API job or writing its
request never means completion. An unconfirmed offered command returns `uncertain`; a caller must reconcile its
state before deciding whether to send another command. Failed confirmation parks later work until recovery.

The source capability must identify a verified server lifetime. `Restart` reconnects to that same server, preserving
accepted work and reconciling offered commands; use `End` and a new source for a replacement server. `End` completes
unconfirmed work as uncertain, fails never-offered calls as expired, and drains every original job. A complete
one-shot reply remains valid if its socket later reports a close error. Other Herdr command families still use the
adapter interface above and do not yet provide these correlated completions.

`tmux::drive::Driver<T>` provides correlated `prefix(call, node, map, state)` reads. The result is the native prefix
key, repeat interval and ordered bindings (raw key, command and repeat flag), matching the helper's prefix table.
`control::Prefix` and `control::Binding` are shared data types; the tmux driver reexports the same types.
It waits for all three exact native replies; a failed read returns its complete error, never a partial table.
Accepted reads run in FIFO order and complete through the same committed State barrier. A backend or one of this
source's live nodes can be the target; the driver checks ownership again at queue head. Root call ids never repeat.

Construct it with a fresh `Tmux` or hand it an already bound parser after the previous writer has drained. The host
owns one verified, exclusive control stream and names that stream incarnation with the source capability. Send
`Start` for a fresh `-C` client; a fresh `-CC` client starts on its DCS marker. Feed complete control lines. The
driver's Write effects borrow bytes through `data(token)`; return exactly one Written result per original token.
Short writes retain their remaining bytes; blocked or zero writes wait for an explicit Writable event.

`End` removes this source's nodes and completes unconfirmed offered reads as uncertain, never-offered reads as
expired. Cancel asks the host to cancel the original write; its original token still gets one result. Keep the
driver until `settled()`. A late result after End releases buffers without producing new effects or completions.
An Unavailable effect means the host must release that original control stream. A replacement stream uses a new
driver and capability: a second DCS marker retires the original source without replaying its accepted work or
offering its queued bytes to the replacement. Prefix reads do not execute native binding commands or change focus.
Tmux's remaining command families still use the adapter interface without correlated app completions.

With optional feature `control`, `control::native::Port` provides input, guarded keys, control-process discovery and
process/TTY checks for an already owned Native PTY. It shares `control::State<T,E>` and its commit barrier;
`T: From<native::Reply>` and `E: From<native::Host>` let the root keep its own result/effect types. Its immutable
resource handle names one owned lifetime, never a native fd. The caller owns that resource, its pane/model and the
binding store. This family does not create Native logical workspaces or choose layout/launch policy.

The host executes real process/foreground queries and supplies registered harness-match indices. Guarded writes
must recheck process identity, executable and foreground ownership at the actual write boundary; a queue-time
check alone is insufficient. A refusal credits no bytes. Input completes after actual acknowledged writes;
short writes and the original intent boundaries are retained, including for uncertain keys. Blocked writes wait
for Ready. Closing waits for the outstanding write's actual result; keep its buffer and token until then.

Check failure is not proof of binding death. An independent liveness result can produce Unbound for a still-matching
old binding. The root applies and commits this pure data notification before forwarding that Check completion;
it must preserve a replacement binding. A Keys refusal alone need not clear a live binding. End retires the input
lease; `settled()` is true only after retirement and every original effect/write has settled. Late replies cannot
type on a replacement resource. The PTY owner decides when to close its OS handles and source model.

The optional feature reuses helper-core's Process/Input/Error types and therefore has that local package's OS/C
build requirements. Default model/codec/observer builds have no active helper-core dependency. It does not register
the helper's full Native workspace/claim/launch controller or replace the step-two proxy by itself.

## Speed

`simd`: byte search (`find`, `positions`, `splitn`), tmux's octal unescaping and base64 decoding, each with a
`plain` reference and a vector path (SSE2 on x86_64, NEON on aarch64, both always present; plain elsewhere).
`benches/decode.bench.rs` runs both on recorded streams; every run checks the outputs are equal. Medians of 21 runs
on one core (Xeon E5-2689 v4, shared with other work):

| path                                  | plain     | vector         |       |
| ------------------------------------- | --------- | -------------- | ----- |
| tmux `%output`, `find` listing        | 1477 MB/s | 1808 MB/s      | x1.22 |
| tmux `%output`, agent TUI             | 1467 MB/s | 3127 MB/s      | x2.13 |
| herdr frame lines, JSON + base64      | 413 MB/s  | 1718 MB/s      | x4.16 |
| newline search, tmux stream           | 2345 MB/s | 13755 MB/s     | x5.86 |
| tmux stream through `Tmux` into model | -         | 1313-1465 MB/s |       |

Escape-dense output (a `\015\012` every few bytes) gains least: each escape costs a branch and a reload. A shuffle
based kernel would remove that; not done, since the whole adapter path is already above a gigabyte per second.

### Against the helper

`oracle/` (a separate package, not a dependency of the crate) feeds the same recorded streams through what
Dispatch's helper does today and through this crate, and checks both reach the same result every run: `cd oracle &&
cargo build --release`, then `taskset -c <core> target/release/dispatch-protocol-mux-oracle [runs] [name] [crate|helper]`
from this directory (a name picks rows, a side runs only that side, for a profiler). Medians of 21 runs, both sides
interleaved on one core; `release` is the default profile, `ship` is the helper's own release profile (fat LTO, one
codegen unit, `opt-level = "s"`, `panic = "abort"`):

| row                         | helper does                                         | crate does                                  | release | ship   |
| --------------------------- | --------------------------------------------------- | ------------------------------------------- | ------- | ------ |
| tmux stream, `find` listing | control reader: lines, events, decoded output       | lines, `Tmux`, model, output events         | x3.51   | x3.40  |
| tmux stream, agent TUI      | same                                                | same                                        | x4.16   | x3.73  |
| tmux stream, control test   | same (window and session changes, replies, output)  | same, and every notification into the model | x1.82   | x1.75  |
| tmux snapshots              | reader, then its snapshot parser (windows, layouts) | sent line read, replies into the model      | x1.11   | x1.01  |
| herdr frames                | JSON, then its frame decoder (base64)               | `Herdr` on the pane channel: pane output    | x5.10   | x11.87 |
| herdr snapshots             | JSON, snapshot reader, topology                     | `Herdr`: JSON into the model                | x1.21   | x1.55  |
| herdr snapshots, JSON only  | its JSON parser (a yyjson port)                     | `json::parse`                               | x1.05   | x1.23  |

Rates in that release run (they move with other work on the core; the ratios are taken side by side): tmux streams
476-1483 MB/s against 262-371, tmux snapshots 145 against 131, herdr frames 1365 against 268, herdr snapshots 285
against 236, JSON 1124 against 1071. The tmux snapshot row reads the app's queries with renamed and terminal
devices now (both sides do); its margin under the ship profile is thin (x1.01).

Not the same work everywhere, and said where: the crate's tmux rows also keep the versioned model up to date (the
helper's conversion of its snapshot into the app's topology is not reachable from outside its crate, so its side
stops at the parsed snapshot); the crate reads each sent line (here the app's) to know what its replies answer, the
helper knows its own queries. Its JSON parser checks UTF-8 as it reads, the crate when a string is taken (`Value::str`).

## Tests

`cargo test`. Fixtures are real traffic from Dispatch's replay corpus (`fixtures/PROVENANCE.md`,
`fixtures/generate.py`), with the topology the recorded helper reported to the app at each point:

- each selected tmux and herdr fixture played into an observing adapter; the model's state compared with the helper's
  reports (keys, windows, layouts, focus, names, whether renamed, directories, sizes): all 82 tmux reports match (4 more are the
  helper's own placeholders between control clients, not tmux state); 12 of 13 herdr reports match, the other is a
  size herdr had not drawn at yet (the helper reports the size it asked for); the helper's topology has no agent
  states, so those are checked against herdr's own reports: a claude agent unknown, blocked, idle, working;
- output routed to the right pane, decoded the same as an independent decoding;
- each recording's history checked at every version (a container names its children's versions; a unit at or
  below an older tree's version is in that tree, so `changes` from any tree a receiver showed is enough; every unit
  survives its bytes) and delivered to a `Replica` as a sender would: the changes since the receiver's last
  acknowledgement (which arrives late or not at all), units lost, duplicated, delayed past later ones and shuffled;
  after every unit the replica shows a tree the model had, never an older one, and at the end the model's; and in
  order;
- random edits of every kind (moves across windows and sessions, removal, renames, sizes, a child listed twice,
  nodes leaving the tree and coming back) the same way; every subset of one such history's units, in random orders
  with repeats;
- the vector paths against plain on every recorded line and on random cuts of it.

The same tests pass on aarch64 (NEON) under qemu.

Fixture matches are not whole-corpus parity. Recorded helper topology can also include dismissed-pane filtering,
retained descriptors after a control client exits, and a requested terminal size before its rendered frame arrives.
Those need the corresponding host policy or size intent; a native observer alone cannot reconstruct them.

The fixture extractor keeps captured I/O errors separate from native bytes. Its optional `fault` sink receives the
complete error and unfinished line buffers; without a sink it refuses that input with `SourceFault`. Collecting an
error does not create a reply, source-end event or topology pass. `python3 fixtures/generate.test.py` checks these
contracts against real captured I/O, including a snapshot connection reset before its reply.

## Limits

- One tmux control client sees one session (tmux sends output only for it); several clients, several adapters.
- herdr pane commands (`pane_current_command`) are not reported; herdr agent states come per pane, so the driving
  adapter resubscribes when its panes change.
- `detached` is the host's (the app dismissed a node): no adapter sets it. Terminal devices: tmux names them; herdr does
  not (a host that finds a pane's device itself sets it); the app's device numbers are a stat of the name on the
  host. Split ids (the app keeps user-set split sizes by them) are not carried: a split is its window's key and its
  path in the layout, as the helper derives tmux's.
- tmux reports no agent state. Callers that know one (a program's own status reports in its output, agent hooks)
  set it with `Model::set(pane, |p: &mut Pane| &mut p.agent, Some(agent))`.
- Window size changes for herdr are not available (herdr sizes from its attached clients).
- Versions are u32 (a step per state change, not per output byte).
