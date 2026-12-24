# dispatch-protocol-mux

The multiplexer state machine: one model of backends, sessions, windows and panes for tmux, herdr and a plain pty
("native"), the adapters that turn each multiplexer's traffic into that model and model commands into its traffic, the
tree's changes as self-contained units with their bytes, and a replica that shows a tree the model had from units
arriving late, out of order, twice or never. Pure: no sockets, processes or clocks. It depends only on
`helper/protocol/messages`.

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

Not here: terminal emulation (the term crate gets this crate's pane events), datagrams, transport priorities, and
starting or connecting to multiplexers.

## Model

- Nodes are root -> backends -> sessions -> windows -> panes. Each has a u16 id handed out by the model (0 is the
  root) and a key: its name where it lives, never changed, unique within its backend, the same across reconnects (ids
  are not).
- Structure lives in containers: a backend's session list, a session's window list, a window's layout (a tree of
  rectangles whose leaves are panes). A node's parent is derived from them. A child a container takes leaves its old
  container in the same step; a child no container holds is kept, out of view, until it is placed again or removed.
- A window's `renamed` says that someone named it, not the multiplexer after its program. `Window::visible()` is what
  shows: zoomed, the active pane over the whole window.
- A pane's `agent` is typed like the app's program status (state, what a blocked agent waits for, progress, name,
  message). Its `chat` is the object the host names the bound agent session by.
- `detached` on a session, window or pane: the app dismissed it and the multiplexer keeps it. Only the host sets it. A
  node shows when neither it nor a container above it is detached.
- Keys: tmux `$1`, `$1:@2`, `$1:%3` (windows and panes within their session, as a window linked into two sessions is
  in each); herdr its own (`w1`, `w1:t3`, terminal ids); native the caller's name for the pty, with `/window` and
  `/session` for its containers.
- Flags: `ACTIVITY` (output while the pane was not shown), `BELL`, `ATTENTION` (a notification a caller saw in the
  output, via `Model::alert`). Agents report through the pane's agent, not flags.
- A program that describes nodes (a tmux stream, a herdr server) can never take the last ids: its nodes are made only
  while 4,096 stay free (`Keys::bounded`, `RESERVE`).

## Versions and units

The same shape as `helper/term`: `changes(v)`, a replica, a snapshot.

- Edits are staged; `Model::commit` makes them one step (a u32 version) and stamps every node whose unit changed.
  Adapters only stage. The caller commits, for example after each read, so the middle of a read is never published.
- A unit is a node's key, its body and the exact version of each child it lists. So the root's unit at a version is
  the frame of the whole tree. A node's version changes with its body, with a child's version (so every change reaches
  the root), and when it comes into the tree, with everything under it. A node that moves inside the tree keeps its
  version.
- `Model::changes(since)` is every unit of the tree newer than `since`, each before its children. A node placed again
  comes with a new version.
- `Replica` shows the newest root whose units it holds, transitively, at exactly the versions named, and only if they
  make a tree. So it shows only trees the model had and never goes back. It keeps the shown tree and newer units only:
  an older one is never needed.
- Bytes: id, version, key, a byte `Unit::FORMAT << 3 | kind` (a decoder reads only its own format, 2), the body, then
  the children's versions as distances back from the unit's own. Numbers are LEB128, text is length and UTF-8, an
  optional id is 0 or id + 1, flags are 0 or 1. A unit delimits itself, and decoding never panics.
- `frames::write`, `frames::read`: units as the definitions' frames of the tree. Fields the model lacks (splits'
  weights, directories of sessions and windows, a pane's activity time and device, an agent's summary) are left out.
- A change sends the changed nodes and the containers above them, so its size follows the tree's depth and fan-out,
  not its node count. A backend's key is in every change, so a host should name backends briefly. A unit is never
  split; only extreme content (a kilobyte title, some 300 windows) makes one larger than a datagram.
- Events for the term crate, in the order things happened and not at commit: `Output(pane, bytes)`, `Resized(pane,
  cols, rows)`, `Closed(pane)`.
- Hints for priorities (not synchronized): `Model::hint(pane)`. `Model::show(panes)` sets the union of shown panes and
  clears nothing. `Model::visit(pane, now)` records focus or input and clears `ACTIVITY` and `BELL`, not `ATTENTION`.
  Shared hosts keep each viewer's clocks outside the model.

## Adapters

One shape (`Adapter`): `receive(channel, data)` for what the multiplexer sent, `sent(channel, line)` for lines someone
else wrote to it, `command(Command)`, `start`. Output is a list of `Out` for the caller to carry out. An adapter
drives (sends its own subscriptions and snapshot queries, one snapshot at a time) or observes. Line protocols take one
line per `receive` (cut with `Lines`, one per connection). Commands only ask: sizes and focus are what the multiplexer
reports back.

- **`Tmux`**: one control client is one session, in the backend it was given.
  - Notifications that carry state apply at once. Replies are matched in order to the commands sent and read by field
    name from the command's format, so any client's queries are understood. After a failing command tmux skips the
    rest of its line.
  - The DCS line of `tmux -CC` (re)starts it; `start` does for `tmux -C`. Over a pty a line can end in `\r\r\n`: every
    trailing `\r` goes.
  - `%window-close` keeps a window still linked to the session; only `%unlinked-window-close` removes it. Filtered
    lists and formats without window ids never remove windows missing from their reply. Only a complete pane list
    removes panes: `join-pane` can close the source window before the pane is reported in its destination.
  - A pane's size is its terminal's, not its layout rectangle's: pane-status rows and scrollbars take part of that.
- **`Herdr`**: every request line is its own API connection, and replies and events come back on the control channel.
  A `session_snapshot` is the whole state: workspaces are sessions, tabs are windows, panes are keyed by terminal id,
  which survives moves. An `events.subscribe` line keeps its connection open and replaces the previous one. Agents
  come from the snapshot (`agent_status`, name, label); herdr has no blocked kind or progress. Agent events come per
  pane, so a driving adapter subscribes again when its panes change.
- **`Native`**: one pty is one session, window and pane, named after the caller's name for it.

### Source effects and completions

`control::State<T, E>` owns the model and stages typed host effects and caller completions. `commit()` returns the
tree version, terminal events, effects and confirmed results together: publish the state before forwarding results.
`control::Writes<T>` handles short writes without crediting unwritten bytes. A producer can also borrow a host's own
model through `control::Context`, as `helper/bin` does.

`herdr::drive::Driver` drives a herdr server through host-executed effects (`drive::Host`, `watch::Host`):

- **Observation.** Every pane's screen is kept, streamed by its own observer: herdr sends frames only when the screen
  changes. A server whose protocol is not 19 or 22, or a pane whose stream fails, announces its reason and is read
  with `pane.read` instead, at most once a second (`Interval` sets a longer one). Observing never takes input
  ownership and never resizes the server. A rendered frame is not the program's bytes: it has no bells and no input
  modes.
- **Commands.** `submit(call, Plan, map, state)` and `rename` run in order, one at a time. Each waits for its
  correlated reply and then for a snapshot asked for after it; an older snapshot cannot confirm it. A command that may
  have run without confirmation returns `uncertain`: the caller reconciles before deciding to send another. Call ids
  are never reused. Labels have 1 to 256 UTF-8 bytes and no control characters.
- **Lifetimes.** The source capability names one verified server lifetime. `Restart` reconnects to that server; a
  replacement server is `End` and a new source. `End` removes the source's nodes and settles its calls. Keep the
  driver until `settled()`: late results belong to their original lifetime and cannot reach a replacement pane.
  Unknown or repeated result tokens assert.

`tmux::drive::Driver` (correlated reads of the prefix table) and the feature `control` (`control::native::Port`:
input, guarded keys and process checks for one native pty) have the same shape. Only their own tests use them.

## Speed

`simd` has byte search, tmux's octal unescaping and base64 decoding, each with a `plain` reference and a vector path
(SSE2, NEON). `benches/decode.bench.rs` runs both on recorded streams and checks that the outputs are equal.

`oracle/` (a separate package) feeds the same recorded streams through independent reference parsers and through this
crate, checks that both reach the same result, and prints both times: `cd oracle && cargo build --release`, then
`taskset -c <core> target/release/dispatch-protocol-mux-oracle [runs] [name] [crate|helper]`. The crate was faster on
every row, least on tmux snapshots and JSON.

## Tests

`cargo test`. Fixtures are real traffic from Dispatch's replay corpus (`fixtures/PROVENANCE.md`,
`fixtures/generate.py`), with the topology the recorded helper reported to the app at each point.

- Matching the fixtures is not parity with the whole corpus. A recorded topology can include dismissed panes,
  descriptors kept after a control client exits, and a size asked for before its frame arrives: those need the host's
  policy, which an observer cannot reconstruct.
- `python3 fixtures/generate.test.py` checks that captured I/O errors stay apart from native bytes: without a `fault`
  sink the extractor refuses such input.

## Limits

- One tmux control client sees one session (tmux sends output only for it); several clients, several adapters.
- tmux reports no agent state. Callers that know one set it with `Model::set(pane, |p: &mut Pane| &mut p.agent,
  Some(agent))`.
- herdr names no terminal device and no pane command; a host that finds them sets them itself.
- Window size changes for herdr are not available (herdr sizes from its attached clients).
- Split ids are not carried: a split is its window's key and its path in the layout.
- Versions are u32 (a step per state change, not per output byte).
