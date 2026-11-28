# Helper protocol

Maintained by hand until its generator, `helper/protocol.py`, exists: keep it in step with `helper/core/src/dispatch/table.rs` and the encoded records.

This describes the current compiled interfaces. Native availability is checked by the selected producer; an explicit implementation is not a guarantee for every native version.

## Framing

Each frame is `u32LE length | u8 kind | u64LE request_id | body`. Length counts kind, id and body (9 + body bytes); the complete header is 13 bytes.

Kinds: `Request = 1, Response = 2, Notify = 3, Cancel = 4, Chunk = 5,`. Request/response/notify bodies use the generated binary value codec: eight-byte schema id, LE numbers/lengths, generated symbol/record ids. JSON is never sent on the UI wire. Cancel addresses the original request id. IDs identify a client request, not a native process.

The advertised frame body limit is 12000013 bytes. Any response or notification exceeding 65536 bytes uses ordered Chunk frames; small messages remain inline.

A Chunk body is `u64LE sequence | raw bytes`, starting at sequence 0, with at most 65536 raw bytes. Its id is the original request id. The final original-kind binary frame has `stream: {chunks:u64, bytes:u64, encoding:"value"|"binary"}` and optional `result` metadata or `error`.

For value streams concatenate raw chunks and decode the original full binary envelope; for binary streams keep raw bytes and the final result metadata. Validate id, contiguous sequences and exact totals. A final error discards partial data. Logical size and per-frame size are distinct.

Request: `{method:string, params:operation parameters}`. Response: `{result:value}` or `{error:Error}`. Notify: `{method:string, params:value}`. Backend/terminal/chat opens install observers on that request id (bounded, [Limits](#limits)). Cancellation retires an observer and unsent data; a begun frame is completed so later frames remain valid.

Envelope syntax and duplicate keys are checked first; disabled operations return permission_denied before per-operation decoding. Allowed requests reject unknown parameters and decoded duplicate keys, including nested objects. Schema fields below are accepted fields; handlers enforce required fields and value relationships. Missing params use the existing empty-params path.

Integers use binary numeric tags, paths are UTF-8 strings, Option<T> encodes null, Vec<T> encodes arrays, tuples encode arrays and unit encodes null. i128 metadata timestamps retain decimal strings. Ordinary byte fields retain base64; binary response chunks do not. Hello.version is the generated schema id interpreted as LE u64; a mismatched body schema returns outdated and requires reinstall.

## Limits

What clients may hold in one helper at once (`helper/core/src/helper/limits.rs`). Every bound sits far above what the apps hold on a connection (the Mac: a backends.open per session, and per open terminal at most an attach, a terminals.observe and a chat.open or two; a few hundred requests in flight on a slow link with `requests.backlog`), so only a runaway or hostile client meets one; no option changes them.

| Bound | Value | Past it |
| --- | --- | --- |
| Connections a listening helper (login bus, local socket) serves | 64 | the new connection gets one frame, a Response to request id 0 (which no client sends) carrying the `busy` error, and is closed before anything is read; the helper logs each refusal on stderr. Those already served are not affected. A stdio helper has its one client |
| Open requests per connection (sent and not yet answered, subscriptions included) | 16,384 | `busy` |
| Open requests in the helper | 65,536 | `busy` for a connection with 2,048 or more open; one below that is still admitted |
| Subscriptions per connection (`backends.open`, `terminals.attach`, `terminals.observe`, `chat.open`, a sized `terminals.create`) | 8,192 | `busy`; nothing is opened |
| Subscriptions in the helper | 32,768 | `busy` for a connection with 2,048 or more open; one below that still opens more |
| Announced bytes of frames over 65,536 bytes still arriving, all connections together | 64 MiB | a large frame is still admitted within its connection's fair share: 64 MiB divided among the connections holding one, itself included (half with one other, a fifth with four). Past both the frame is read to its end and dropped, a request answered `busy`. Frames up to 65,536 bytes are always read. A connection whose input ends releases its share at once |
| One frame | 12000013 bytes (Framing) | the connection is closed, as before |

`busy` here is the shared Error `{code: "busy", message}`, its message naming the bound ("8192 subscriptions are open on this connection; this one did not open", "65536 requests are open in this helper; this one did not run", "The helper is receiving too many large requests at once; this one did not run", "The helper already serves 64 connections; try again once one closes"). The request did not run: nothing reached a multiplexer, agent, plugin or file, and its id is free again once answered, so a retry cannot repeat any effect. A client may retry it with backoff, as the Files transfer does for every `busy` (`FileTransferEngine.retryingBusy`); otherwise the apps show it. The Mac's `HelperConnection` fails every request of a refused connection with the refusal's error, so its SSH setup, after the one more attempt it gives any failed step, reports the helper's reason instead of a helper that stopped before it answered. Cancelling a subscription, or its request being answered, frees its place at once.

**Fairness.** Bounds are per connection first: a connection that floods is refused while the others keep being read and answered in their turn. The helper-wide bounds refuse only connections past their share (2,048 open requests, 2,048 subscriptions, a fair share of large input), so a healthy connection is admitted whatever a flood holds.

**Identical subscriptions** (one target, such as two `terminals.observe` of one terminal, from one connection or several) share one entry of the helper's subscription index, while each request keeps its own stream: both get every notification, in the order the subscriptions were opened, as before. An update looks up only its own targets (its terminal's attaches, observes and chats, its backend's opens), so its cost does not grow with subscriptions of other targets.

**A crowded helper** (more than 32 connections, or more than 32 MiB of large frames announced) closes connections that hold a place without using it. A connection is unsettled while it has a frame begun and not finished, has never completed a frame, has its input ended with replies still owed, or holds no open request (no subscription, no reply owed). An unsettled connection is closed after 60 s without traffic either way (bytes read from it or written to it), whether the helper reads it at the time or not (its own output backed up does not shelter it). Unless it only holds no open request, it is also closed 60 s plus its frame's announced length at 16 KiB/s after it became unsettled (a completed frame starts that again), however it trickles: a 12 MB frame has about 13 minutes. A connection with an open request (any subscription: the Mac's always has its backends open) and no partial frame is never closed for this. So under pressure a healthy client whose link stalls mid-frame for the idle time, or sends a large frame slower than 16 KiB/s, is closed and must reconnect, and a client that waits with nothing open must reconnect too. Below that pressure nothing is timed: a partial frame waits however long, as before, holding at most one frame's bytes. The helper reads its clock for this only while crowded.

## Operations

E means the shared Error object: invalid_input, permission_denied, unsupported, unavailable, expired, destination_changed, cancelled, io_failure, busy or deadline when returned by the selected path. Producer inventories below add native/runtime errors; error lists are not promises that every operation emits every code.

Mux references are opaque registration indexes; global entity IDs carry their mux route. With no explicit route core resolves the entity or registered default backend. A chat session selector resolves only a current parent/side Binding; the app never substitutes a PID.

| Operation | Accepted params | Result | Route / producer entry points | Errors |
| --- | --- | --- | --- | --- |
| `hello` | `{ features: string[] (optional, see Features) }` | `Hello JSON object encoded by this handler; with features: also features: string[] (the accepted ones) and the feature operations in ops` | core.hello | E + producer errors |
| `echo` | `JSON` | `the unchanged params JSON value` | core.echo | E + producer errors |
| `permissions.reduce` | `{ capabilities: string[] }` | `null` | core.reduce; claude.revoke (override); codex.revoke (override); pi.revoke (trait default) | E + producer errors |
| `backends.list` | `{ mux: u64 }` | `Vec<Backend> without mux; Vec<String> with mux` | core.backends; herdr.backends (override); native.backends (override); tmux.backends (override); herdr.external (override); native.external (override); tmux.external (override) | E + producer errors |
| `backends.open` | `{ mux: u64; key: string }` | `Id, published as backend.opened` | core.open; herdr.open (override); native.open (override); tmux.open (override) | E + producer errors |
| `backends.create` | `{ mux: u64; key: string }` | `Id` | herdr.start (trait default: open); native.start (trait default: open); tmux.start (override: starts a detached session when no server runs); herdr.open (override); native.open (override); tmux.open (override) | E + producer errors |
| `multiplexers.list` | `{ }` | `list of {mux, name, external, claimed, program} for every registered multiplexer` | core.multiplexers | E + producer errors |
| `launches.list` | `{ }` | `Vec<Launch>` | core.launches | E + producer errors |
| `containers.create` | `{ mux: u64; parent: u64 }` | `Id` | herdr.create (override); native.create (override); tmux.create (override) | E + producer errors |
| `terminals.create` | `{ mux: u64; parent: u64; beside: u64; cwd: string or null; launch: u64; command: string or null; size: { rows: u64; columns: u64; cell_width: u64; cell_height: u64 }; rows: u64; columns: u64; cell_width: u64; cell_height: u64; environment: string[]; integration: bool }` | `Id; with size, terminal.created then the terminals.attach stream` | core.create; claude.key (override); codex.key (override); pi.key (override); herdr.attach (override); native.attach (override); tmux.attach (override); herdr.create (override); native.create (override); tmux.create (override) | E + producer errors |
| `backends.prefix` | `{ mux: u64; node: u64 }` | `Prefix` | herdr.prefix (override); native.prefix (trait default); tmux.prefix (override) | E + producer errors |
| `backends.command` | `{ mux: u64; node: u64; command: string }` | `()` | herdr.command (trait default); native.command (trait default); tmux.command (override) | E + producer errors |
| `entities.rename` | `{ mux: u64; node: u64; name: string }` | `()` | herdr.rename (override); native.rename (override); tmux.rename (override) | E + producer errors |
| `entities.focus` | `{ mux: u64; node: u64 }` | `()` | herdr.focus (override); native.focus (override); tmux.focus (override) | E + producer errors |
| `memberships.move` | `{ mux: u64; node: u64; parent: u64; before: u64 }` | `()` | herdr.move_member (override); native.move_member (trait default: r#move); tmux.move_member (trait default: r#move); herdr.r#move (override); native.r#move (override); tmux.r#move (override) | E + producer errors |
| `memberships.reorder` | `{ mux: u64; node: u64; parent: u64; before: u64 }` | `()` | herdr.r#move (override); native.r#move (override); tmux.r#move (override) | E + producer errors |
| `memberships.place` | `{ mux: u64; node: u64; place: { kind: string; parent: u64; before: u64; label: string; workspace: u64; target: u64; axis: string; ratio: number } }` | `()` | herdr.place (override); native.place (override); tmux.place (override) | E + producer errors |
| `layouts.resize` | `{ mux: u64; node: u64; ratio: number }` | `()` | herdr.split (override); native.split (override); tmux.split (override) | E + producer errors |
| `layouts.zoom` | `{ mux: u64; terminal: u64; zoomed: bool }` | `()` | herdr.zoom (override); native.zoom (override); tmux.zoom (override) | E + producer errors |
| `close.request` | `{ mux: u64; node: u64; policy: string; check: bool }` | `Closed` | core.close; herdr.close (override); native.close (override); tmux.close (override); herdr.idle (override); native.idle (override); tmux.idle (override) | E + producer errors |
| `terminals.attach` | `{ mux: u64; terminal: u64; size: { rows: u64; columns: u64; cell_width: u64; cell_height: u64 }; rows: u64; columns: u64; cell_width: u64; cell_height: u64; takeover: bool }` | `() (notification; observer stays open)` | herdr.attach (override); native.attach (override); tmux.attach (override) | E + producer errors |
| `terminals.observe` | `{ terminal: u64 }` | `notifications until cancellation; only failure ends the request.` | core.observe | E + producer errors |
| `backends.claim` | `{ mux: u64; enabled: bool }` | `null. enabled:false stops claiming that mux's clients in terminals.` | core.claim; herdr.enable (trait default); native.enable (trait default); tmux.enable (override) | E + producer errors |
| `terminals.release` | `{ mux: u64; terminal: u64 }` | `null once the client the probe found in `terminal` left` | core.release; herdr.release (override); native.release (trait default); tmux.release (trait default) | E + producer errors |
| `terminals.input` | `{ mux: u64; terminal: u64; bytes: base64 string or u8[]; subscription: u64 }` | `null; input_window renewal follows committed native input` | core.input; herdr.input (override); native.input (override); tmux.input (override) | E + producer errors |
| `terminals.follow` | `{ terminal: u64; following: bool; subscription: u64 (optional) }` (feature `terminals.follow` only; see Features) | `null`; `following: true` after `false` answers once that subscription's repaint is queued | core.terminals_follow; herdr.restore (override); native.restore (trait default: unsupported); tmux.restore (override) | E + producer errors |
| `terminals.ack` | `{ terminal: u64; bytes: u64; subscription: u64 (optional) }` (feature `terminals.window` only; see Features) | `null` | core.terminals_ack | E (`invalid_input`: unknown params, `bytes` missing, `subscription` needed) |
| `login.release` | `{ session: string; path: string }` (feature `login.release` only; see Features) | `null` once `~/.dispatch/sessions/<session>/ready` names `path`: the waiting SSH login (the Mac's `SSHLauncherCommand.remoteCommand`) then checks that helper itself and runs it. As the Mac's release script (`SSHBootstrap.publish`) did, on a disk worker, through descriptors: `$HOME` (this process's, followed) owned by the account and not writable by group or others; `.dispatch`, `sessions` and `<session>` each made 0700 if missing, then opened without following a link and required to be a folder of the account with mode 0700; no `ready` (or link) there yet; `path` written with a newline to a new `ready.<pid>` (O_EXCL, 0600), then renamed to `ready` without replacing one. `session` 24 lowercase hex digits, `path` `.dispatch/bin/versions/<64 hex>/dispatch-helper` or `dispatch/bin/versions/<64 hex>/dispatch-helper` (`invalid_input`). Needs no grant (it runs in the Mac's greeting probe, started with `--capabilities ''`, before any grant exists, like `hello`) | core.login_release | E (`invalid_input`: unknown or malformed params; `unavailable` with the script's reason: `no home folder`, `home folder writable by others`, `unsafe folder <name>`, `cannot create folder <name>`, `session already released`, `cannot write the ready file`, `cannot release the session`) |
| `terminals.keys` | `{ terminal: u64; keys: base64 string or u8[]; binding: { session: string; pid: u64; start: u64[] } }` | `null` | core.keys; claude.identify (override); codex.identify (override); pi.identify (override); herdr.keys (override); native.keys (override); tmux.keys (override) | E + producer errors |
| `terminals.resize` | `{ mux: u64; terminal: u64; size: { rows: u64; columns: u64; cell_width: u64; cell_height: u64 }; rows: u64; columns: u64; cell_width: u64; cell_height: u64 }` | `()` | herdr.resize (override); native.resize (override); tmux.resize (override) | E + producer errors |
| `terminals.scroll` | `{ mux: u64; terminal: u64; lines: i64; page: bool; column: u64; row: u64; modifiers: u64 }` | `()` | herdr.scroll (override); native.scroll (override); tmux.scroll (override) | E + producer errors |
| `terminals.ready` | `{ mux: u64; terminal: u64 }` | `Screen` | herdr.screen (override); native.screen (override); tmux.screen (override) | E + producer errors |
| `terminals.publish` | `{ mux: u64; terminal: u64; text: string; cursor: { column: u64; row: u64 }; faint_tail: bool }` | `null` | core.publish; herdr.publish (override); native.publish (override); tmux.publish (override) | E + producer errors |
| `terminals.control` | `{ terminal: u64; event: string; bytes: base64 string or u8[] }` | `ControlTarget when claimed; null on data/end` | core.control; herdr.control (trait default); native.control (override); tmux.control (trait default); herdr.claim (trait default); native.claim (trait default); tmux.claim (override); herdr.stream (trait default); native.stream (trait default); tmux.stream (override) | E + producer errors |
| `renderer.request` | `{ mux: u64; terminal: u64; changed: bool }` | `Screen` | herdr.screen (override); native.screen (override); tmux.screen (override) | E + producer errors |
| `terminals.seek` | `{ mux: u64; terminal: u64; offset: u64 }` | `()` | herdr.seek (override); native.seek (override); tmux.seek (trait default) | E + producer errors |
| `terminals.history` | `{ terminal: u64 }` | `none` | no producer | unsupported |
| `clipboard.request` | `{ terminal: u64 }` | `none` | no producer | unsupported |
| `chat.open` | `{ terminal: u64; session: string or null; transcript: { key: string; path: string; session: string; earlier: string or null } }` | `Chat for {terminal, session?}; for {transcript}, chat.archive` | core.chat; claude.key (override); codex.key (override); pi.key (override); claude.name (override); codex.name (override); pi.name (override); claude.native_queue (trait default); codex.native_queue (override); pi.native_queue (trait default); claude.state (override); codex.state (override); pi.state (override); claude.commands (override); codex.commands (override); pi.commands (override); claude.history (override); codex.history (override); pi.history (override); claude.queue (override); codex.queue (override); pi.queue (override) | E + producer errors |
| `chat.state` | `{ terminal: u64; session: string or null }` | `Observed` | core.state; claude.state (override); codex.state (override); pi.state (override); herdr.check (override); native.check (override); tmux.check (override) | E + producer errors |
| `chat.page` | `{ terminal: u64; session: string or null; earlier: string or null; transcript: { key: string; path: string; session: string; earlier: string or null } }` | `Page for {terminal, session?, earlier?} (a live binding); Archive for {transcript} alone (with terminal: invalid_input)` | core.page; claude.history (override); codex.history (override); pi.history (override); claude.read (override); codex.read (override); pi.read (override) | E + producer errors |
| `chat.send` | `{ terminal: u64; session: string or null; text: string; mode: string; command: bool; attachments: string[] (optional, see Attachments) }` | `Sent` | claude.send (override); codex.send (override); pi.send (override) | E + producer errors |
| `chat.command` | `{ terminal: u64; session: string or null; text: string }` | `Outcome` | core.command; claude.command (unsupported stub); codex.command (override); pi.command (override); claude.send (override); codex.send (override); pi.send (override) | E + producer errors |
| `chat.stop` | `{ terminal: u64; session: string or null }` | `Sent` | core.stop; claude.stop (override); codex.stop (override); pi.stop (override) | E + producer errors |
| `chat.models` | `{ terminal: u64; session: string or null }` | `Menu` | claude.models (override); codex.models (override); pi.models (override) | E + producer errors |
| `chat.settings` | `{ terminal: u64; session: string or null; model: string }` | `Menu` | claude.efforts (override); codex.efforts (override); pi.efforts (override) | E + producer errors |
| `chat.settings.set` | `{ terminal: u64; session: string or null; model: string; effort: string or null }` | `Sent` | claude.select (override); codex.select (override); pi.select (override) | E + producer errors |
| `chat.tools` | `{ terminal: u64; session: string or null; record: string }` | `Record` | claude.tool (override); codex.tool (override); pi.tool (override) | E + producer errors |
| `interactions.answer` | `{ terminal: u64; session: string or null; interaction: string; answers: JSON }` | `Sent` | core.answer; claude.answer (override); codex.answer (override); pi.answer (override); herdr.keys (override); native.keys (override); tmux.keys (override) | E + producer errors |
| `interactions.dismiss` | `{ terminal: u64; session: string or null; interaction: string }` | `Sent` | core.answer; claude.answer (override); codex.answer (override); pi.answer (override); herdr.keys (override); native.keys (override); tmux.keys (override) | E + producer errors |
| `queue.list` | `{ terminal: u64; session: string or null }` | `list Vec<Queued>; add Queued; start Sent; others null` | core.queue; claude.native_queue (trait default); codex.native_queue (override); pi.native_queue (trait default); claude.send (override); codex.send (override); pi.send (override); claude.queue (override); codex.queue (override); pi.queue (override); claude.queue_add (unsupported stub); codex.queue_add (override); pi.queue_add (override); claude.queue_edit (unsupported stub); codex.queue_edit (override); pi.queue_edit (override); claude.queue_send (unsupported stub); codex.queue_send (override); pi.queue_send (override); claude.queue_order (unsupported stub); codex.queue_order (override); pi.queue_order (override) | E + producer errors |
| `queue.add` | `{ terminal: u64; session: string or null; text: string; mode: string; command: bool; attachments: string[] (optional, see Attachments) }` | `list Vec<Queued>; add Queued; start Sent; others null` | core.queue; claude.native_queue (trait default); codex.native_queue (override); pi.native_queue (trait default); claude.send (override); codex.send (override); pi.send (override); claude.queue (override); codex.queue (override); pi.queue (override); claude.queue_add (unsupported stub); codex.queue_add (override); pi.queue_add (override); claude.queue_edit (unsupported stub); codex.queue_edit (override); pi.queue_edit (override); claude.queue_send (unsupported stub); codex.queue_send (override); pi.queue_send (override); claude.queue_order (unsupported stub); codex.queue_order (override); pi.queue_order (override) | E + producer errors |
| `queue.update` | `{ terminal: u64; session: string or null; item: string; revision: u64; text: string or null; command: bool }` | `list Vec<Queued>; add Queued; start Sent; others null` | core.queue; claude.native_queue (trait default); codex.native_queue (override); pi.native_queue (trait default); claude.send (override); codex.send (override); pi.send (override); claude.queue (override); codex.queue (override); pi.queue (override); claude.queue_add (unsupported stub); codex.queue_add (override); pi.queue_add (override); claude.queue_edit (unsupported stub); codex.queue_edit (override); pi.queue_edit (override); claude.queue_send (unsupported stub); codex.queue_send (override); pi.queue_send (override); claude.queue_order (unsupported stub); codex.queue_order (override); pi.queue_order (override) | E + producer errors |
| `queue.remove` | `{ terminal: u64; session: string or null; item: string; revision: u64 }` | `list Vec<Queued>; add Queued; start Sent; others null` | core.queue; claude.native_queue (trait default); codex.native_queue (override); pi.native_queue (trait default); claude.send (override); codex.send (override); pi.send (override); claude.queue (override); codex.queue (override); pi.queue (override); claude.queue_add (unsupported stub); codex.queue_add (override); pi.queue_add (override); claude.queue_edit (unsupported stub); codex.queue_edit (override); pi.queue_edit (override); claude.queue_send (unsupported stub); codex.queue_send (override); pi.queue_send (override); claude.queue_order (unsupported stub); codex.queue_order (override); pi.queue_order (override) | E + producer errors |
| `queue.start` | `{ terminal: u64; session: string or null; item: string; revision: u64; mode: string }` | `list Vec<Queued>; add Queued; start Sent; others null` | core.queue; claude.native_queue (trait default); codex.native_queue (override); pi.native_queue (trait default); claude.send (override); codex.send (override); pi.send (override); claude.queue (override); codex.queue (override); pi.queue (override); claude.queue_add (unsupported stub); codex.queue_add (override); pi.queue_add (override); claude.queue_edit (unsupported stub); codex.queue_edit (override); pi.queue_edit (override); claude.queue_send (unsupported stub); codex.queue_send (override); pi.queue_send (override); claude.queue_order (unsupported stub); codex.queue_order (override); pi.queue_order (override) | E + producer errors |
| `queue.reorder` | `{ terminal: u64; session: string or null; items: string[] }` | `list Vec<Queued>; add Queued; start Sent; others null` | core.queue; claude.native_queue (trait default); codex.native_queue (override); pi.native_queue (trait default); claude.send (override); codex.send (override); pi.send (override); claude.queue (override); codex.queue (override); pi.queue (override); claude.queue_add (unsupported stub); codex.queue_add (override); pi.queue_add (override); claude.queue_edit (unsupported stub); codex.queue_edit (override); pi.queue_edit (override); claude.queue_send (unsupported stub); codex.queue_send (override); pi.queue_send (override); claude.queue_order (unsupported stub); codex.queue_order (override); pi.queue_order (override) | E + producer errors |
| `queue.restore` | `{ terminal: u64; session: string or null }` | `list Vec<Queued>; add Queued; start Sent; others null` | core.queue; claude.native_queue (trait default); codex.native_queue (override); pi.native_queue (trait default); claude.send (override); codex.send (override); pi.send (override); claude.queue (override); codex.queue (override); pi.queue (override); claude.queue_add (unsupported stub); codex.queue_add (override); pi.queue_add (override); claude.queue_edit (unsupported stub); codex.queue_edit (override); pi.queue_edit (override); claude.queue_send (unsupported stub); codex.queue_send (override); pi.queue_send (override); claude.queue_order (unsupported stub); codex.queue_order (override); pi.queue_order (override) | E + producer errors |
| `queue.edit` | `{ terminal: u64; session: string or null; item: string; revision: u64; editing: bool }` | `list Vec<Queued>; add Queued; start Sent; others null` | core.queue; claude.native_queue (trait default); codex.native_queue (override); pi.native_queue (trait default); claude.send (override); codex.send (override); pi.send (override); claude.queue (override); codex.queue (override); pi.queue (override); claude.queue_add (unsupported stub); codex.queue_add (override); pi.queue_add (override); claude.queue_edit (unsupported stub); codex.queue_edit (override); pi.queue_edit (override); claude.queue_send (unsupported stub); codex.queue_send (override); pi.queue_send (override); claude.queue_order (unsupported stub); codex.queue_order (override); pi.queue_order (override) | E + producer errors |
| `queue.hold` | `{ terminal: u64; session: string or null; held: bool }` | `list Vec<Queued>; add Queued; start Sent; others null` | core.queue; claude.native_queue (trait default); codex.native_queue (override); pi.native_queue (trait default); claude.send (override); codex.send (override); pi.send (override); claude.queue (override); codex.queue (override); pi.queue (override); claude.queue_add (unsupported stub); codex.queue_add (override); pi.queue_add (override); claude.queue_edit (unsupported stub); codex.queue_edit (override); pi.queue_edit (override); claude.queue_send (unsupported stub); codex.queue_send (override); pi.queue_send (override); claude.queue_order (unsupported stub); codex.queue_order (override); pi.queue_order (override) | E + producer errors |
| `chat.side` | `{ terminal: u64; session: string or null; question: string; read_only: bool }` | `Binding when opening; null when closing` | core.side; claude.side (override); codex.side (override); pi.side (override); claude.side_close (override); codex.side_close (override); pi.side_close (override) | E + producer errors |
| `chat.side.close` | `{ terminal: u64; session: string or null }` | `Binding when opening; null when closing` | core.side; claude.side (override); codex.side (override); pi.side (override); claude.side_close (override); codex.side_close (override); pi.side_close (override) | E + producer errors |
| `installation.install` | `{ launch: u64; enabled: bool; terminal: u64 }` | `Install with status off, restart or ready` | core.install; claude.install (override); codex.install (override); pi.install (override) | E + producer errors |
| `installation.audit` | `{ launch: u64; terminal: u64 }` | `Install with status off, restart or ready` | core.install; claude.install (override); codex.install (override); pi.install (override) | E + producer errors |
| `files.text` | `{ plugin: string; path: string }` | `String`; through an SSH helper a folder → `is_directory` (this Mac's helper: `unsupported`) | files.text (override); stats.text (trait default) | E + producer errors |
| `files.branch` | `{ plugin: string; path: string }` | `Option<String>` | files.branch (override); stats.branch (trait default) | E + producer errors |
| `files.read` | `{ plugin: string; path: string; offset: u64; length: u64; revision: { kind: string; size: u64; device: u64; inode: u64; modified_ns: i128 string or integer; changed_ns: i128 string or integer } or null }` | `binary chunks followed by Metadata`; a folder → `is_directory` (clients show it as one), any other path that is not a regular file → `invalid_request` | core.read; files.read (override); stats.read (trait default) | E + producer errors |
| `files.list` | `{ plugin: string; path: string; hidden: bool; limit: u64; git: bool }` | `Listing`: one level of the absolute directory `path` (itself followed if a symlink), with the directory's `device` and `inode`; entries are lstat'ed, never followed, and carry their own `device` and `inode`; a symlink's `target` is its target's kind, null when it cannot be resolved; `kind` `other` is anything not a file, directory or symlink (fifos, sockets, devices); a directory's `size` is 0; `modified_ns` is nanoseconds since the epoch. The listing fails `changed` if the directory is replaced while it is read. Bytewise name order; names that are not UTF-8 come lossily (U+FFFD), never dropped. `hidden` false leaves out dot-names before counting; `limit` 0 or above 10,000 is 10,000, `truncated` when more exist. `git` is accepted and ignored (`mark` null). A relative path is `invalid_request`, a non-directory `not_directory` | files.list (override); stats.list (trait default) | E + producer errors |
| `files.summary` | `{ plugin: string; path: string; limit: u64 }` | `FolderSummary`: totals of everything below the absolute directory `path`, never following a symlink below it; `files` counts regular files, symlinks and other kinds, `bytes` only regular files' sizes, `folders` directories. Visits at most `limit` entries (0 is 100,000; above 1,000,000 is 1,000,000) and walks at most 5 s; either bound sets `truncated`. Subdirectories it cannot read (their permissions, or a Mac refusing a place it guards) count as folders, their contents are skipped and `truncated` is set, as is a directory whose listing breaks off. A relative path is `invalid_request`, a non-directory `not_directory`, an unreadable `path` `permission_denied` | files.summary (override); stats.summary (trait default) | E + producer errors |
| `files.write` | `{ plugin: string; path: string; bytes: raw bytes (tag 11); mode: u64 or null; replace: bool; parent: FileIdentity; replaced: FileIdentity or null }` | `Metadata` of the written file. The whole file in one request, at most 8 MiB (`limit`): a temporary name beside the target, fsync, then an atomic rename. The parent must still have the identity the client listed; `replace` requires `replaced` and replaces only that exact regular-file identity (`changed` otherwise). `replace` false requires `replaced` null, and anything at the path (a symlink, a socket or an unreadable file too) → `exists`; a file system that cannot rename without replacing → `unsupported`; the parent must exist (`not_found`, `not_directory`) and is resolved first; `mode` null is 0644; the umask applies and set-id bits are dropped. A write cannot overlap a Git config scan/command or archive commit (`busy`) | files.write (override); stats.write (trait default) | E + producer errors |
| `files.pack` | `{ plugin: string; transfer: string; base: string; paths: string[]; limit: u64 }` | `Packed`: one worker job writes a POSIX ustar tar with pax extended headers (long `path`/`linkpath`, `size` over 8 GiB, `mtime` with nanoseconds, large `uid`/`gid`) through one zstd level-1 frame with a content checksum to `<system temporary folder>/dispatch-pack-<32 hex>.tar.zst` (0600, created exclusively). Regular files, folders and symlinks (never followed: each folder is opened without following a link, checked to be what its path showed, and listed through its descriptor); sockets, fifos, devices, and files or folders this account cannot read count in `skipped`; a path inside another selected one is stored once. `paths` must lie inside `base` after `.`/`..` (`invalid_request`). `limit` 0 is 250,000 entries and above 1,000,000 is 1,000,000; more, over 64 GiB of regular-file content, or an archive that would consume the temporary volume's last 64 MiB fails with `limit` and removes the archive. A wide directory is bounded while it is read, before all its names are retained. One pack or commit (`files.unpack.close` with `commit`) per helper at a time (`busy`); a pack dropped while it runs stops during the next 128 KiB file window or before its next entry and answers `cancelled`. A file that changes while packed (identity, size or timestamps) → `changed`; a failure writing the archive → `io`. The first pack of a helper removes this account's `dispatch-pack-*` files older than 24 h. `transfer` is 1 to 64 bytes (`invalid_request`; the apps send a UUID) and belongs to the connection that packed it. What packs hold, running or kept, is bounded: 2 archives per connection (a third → `limit`, "wait for the current copy to finish"), 8 per helper (`busy` while other connections hold them), and 64 GiB of archive bytes per connection and 128 GiB per helper (none left → `limit`; a pack whose archive would pass what is left fails with `limit` and removes it). A kept archive nobody reads (each window `files.read` reads of its path counts) for 10 minutes is removed as its drop would, and its transfer is forgotten; a read of it then answers `limit` saying so. Ownership is the connection's, not its descriptor's: a later connection on the same fd neither counts nor ends an earlier one's archives | files.pack (override); stats.pack (trait default) | E + producer errors |
| `files.pack.drop` | `{ plugin: string; transfer: string }` | `()`: removes the archive, or marks a running pack so its archive is removed when it ends; an unknown transfer is already gone; another connection's → `invalid_request`, and nothing changes. A client's packs are dropped when it disconnects | files.pack_drop (override); stats.pack_drop (trait default) | E + producer errors |
| `files.unpack.open` | `{ plugin: string; transfer: string; target: string; policy: string; names: string[]; parent: FileIdentity; replacements: { name: string; device: u64; inode: u64 }[] }` | `Transfer`: after verifying `target` still has the listed `parent` identity, creates `<target>/.dispatch-copy-<32 hex>/` (0700, never one that exists: `exists`) holding an empty `archive.tar.zst`; later calls touch it only through descriptors while it and `target` are still those folders. `transfer` 1 to 64 bytes (`invalid_request`). `target` an existing folder (`not_directory`, `not_found`), `policy` `replace`, `keep` or `skip` (`invalid_request`). `names` is the exact set of top-level entry names the client packed (1 to 100,000 single names, none empty, `.`, `..`, with `/` or NUL, or starting `.dispatch-copy-`: `invalid_request`); the commit refuses an archive with any other top-level entry, and `policy` applies only to these names. `replacements` is empty for `keep` and `skip`; for `replace` it identifies the subset of those names that existed when listed. A conflict without a replacement identity, or whose identity changed before it is atomically moved aside, is refused (`changed`) and the existing entry stays in place. One open transfer per helper (`busy`); one still open when its client disconnects is closed without commit, whatever grants the client has left by then (a stdio helper waits up to 30 s for that, and for a running commit until it ends) | files.unpack_open (override); stats.unpack_open (trait default) | E + producer errors |
| `files.unpack.write` | `{ plugin: string; transfer: string; bytes: raw bytes (tag 11) }` | `Progress`: the archive bytes staged so far. At most 8 MiB per call and 128 GiB per transfer; a write that would consume the target volume's last 64 MiB also fails (`limit`). A write while the previous one runs → `busy` | files.unpack_write (override); stats.unpack_write (trait default) | E + producer errors |
| `files.unpack.close` | `{ plugin: string; transfer: string; commit: bool }` | `Unpacked`. `commit` false removes the staging folder and reports zeros. `commit` true extracts into `<staging>/tree/` (files created exclusively, never through a symlink; symlinks made last, as stored; modes under the umask without set-id bits; mtimes restored), refusing a top-level entry not in the open's `names` (the message names the first one), absolute names, `..`, empty names, names or link targets over 4096 bytes, name components over 255, entries under a symlink, duplicates, hard links, devices and fifos, a damaged or cut archive, a frame window over 8 MiB (`invalid_request`), more than 1,000,000 entries, 64 MiB of kept names, 64 GiB of content, or content the target's free space less 64 MiB cannot take, checked before each file is created (`limit`), before anything reaches `target`. A commit while a pack, Git command or file write runs → `busy` (the transfer stays open). An uncommitted close (its client leaving) during the commit stops the extraction before its next entry: the commit answers `cancelled` and nothing moves; once entries are moving in it runs to its end. A `target` renamed or replaced since the open → `io` naming the staging folder, which is left where it is; a file system that cannot rename without replacing → `unsupported`. Then each top-level entry moves in by a no-replace rename; on a conflict `replace` sets the existing one aside, moves the new one in and removes the old; if the new one cannot take the name, the old one goes back, or to `name 2`, `name 3`… when its name was taken meanwhile (`io`, the message names it), or stays in `<staging>/old/` when it cannot move at all (`io` naming that path; the staging folder is then kept), `keep` uses `name 2`, `name 3`… (before a file's extension), `skip` leaves it. The moves are all or nothing: when an entry fails (its replacement identity changed, its rename refused, no free number), every entry moved in before it is moved back into the staging tree, only when its name still holds the entry the commit moved in (one moved away or put there meanwhile is never touched, nor given the archive's folder modes), and every original it replaced goes back to its name as spelled on disk (a case-insensitive or normalizing file system matches an incoming `readme.md` to an existing `README.md`, which is set aside and restored as `README.md`), then the commit answers that entry's failure and the target holds what it held before. When the target changed so that this cannot be done in full, the answer is `io` with a message naming the entry that failed, each copy that stays in the target and under which name, each original now under another name (`name 2`…) or still in `<staging>/old/`, and the staging folder, which is kept. The staging folder is removed in every other case. A close sent while an archive write runs waits for it | files.unpack_close (override); stats.unpack_close (trait default) | E + producer errors |
| `files.git` | `{ plugin: string; path: string; args: string[]; limit: u64 }` | `Git`: one read-only git command, run as `git -C <path> --no-pager -c core.quotepath=false -c color.ui=never -c color.diff=never -c core.fsmonitor=false -c diff.external= -c diff.noprefix=false -c diff.mnemonicPrefix=false -c diff.srcPrefix=a/ -c diff.dstPrefix=b/ -c diff.relative=false -c diff.submodule=short -c diff.autoRefreshIndex=false -c log.showSignature=false -c log.decorate=short -c format.pretty=medium -c gpg.program=/nonexistent -c gpg.openpgp.program=/nonexistent -c gpg.x509.program=/nonexistent -c gpg.ssh.program=/nonexistent -c protocol.allow=never [<filters off>] <args…>` (`diff`, `log` and `show` also get `--no-ext-diff --no-textconv` right after the subcommand, and `status` and `diff` get `--ignore-submodules=dirty`, so a submodule is compared by its commit and git never runs inside its checkout), with an absolute trusted `git`, a child `PATH` containing only its directory, `/usr/bin`, and `/bin`, an absolute `HOME`, `USER`, `LC_ALL=C`, `GIT_OPTIONAL_LOCKS=0`, `GIT_TERMINAL_PROMPT=0`, `GIT_PAGER=cat` and `GIT_NO_LAZY_FETCH=1`; system and global configuration are disabled. Filters off: immediately before every requested command the helper runs (in the same way, not through the list below) `git config -z --name-only --get-regexp '^filter\..*\.(clean\|process\|smudge)$'`, and the command gets `-c filter.<name>.clean= -c filter.<name>.process= -c filter.<name>.required=false` for each filter name found. The query is never cached, because included files and conditional includes can change without the repository's config file changing. Helper file writes and archive commits cannot overlap the query and command (`busy`), so a client cannot swap executable configuration into that window. A filter name holding `=` (which `-c` cannot carry) → `unsupported`, git not run. `path` absolute (`invalid_request`). `args[0]` is `rev-parse`, `status`, `diff`, `log`, `show`, `for-each-ref` or `verify-commit` and every later argument must be on that command's list, else `invalid_request` naming it: rev-parse `--show-toplevel`, `--abbrev-ref`, `--verify`, `--short`, ref names; status `--porcelain=v2`, `--branch`, `-z`, `--untracked-files=normal\|all\|no`, `--ignored`, `--ignored=matching\|traditional\|no`, `--no-renames`; diff `--cached`, `--staged`, `--numstat`, `--name-status`, `--stat`, `-z`, `-U<n>`, `--unified=<n>`, `--no-color`, `--find-renames`, `-M`, `HEAD`, object names (4 to 64 hex digits); log `-n <n>`, `-n<n>`, `--max-count=<n>` (n at most 1,000), `--skip=<n>`, `--format=…`, `--pretty=…` (here and for show: empty, holding a `%`, or starting `format:` or `tformat:`; a bare word is a `pretty.<name>` alias from the configuration), `--date=unix\|iso-strict\|raw`, `--all`, `--branches`, `--remotes`, `--tags`, `--grep=…`, `--author=…`, `--regexp-ignore-case`, `-i`, `--fixed-strings`, `-F`, `--topo-order`, `--date-order`, `--first-parent`, `--no-merges`, `--decorate=full\|short\|no`, `--simplify-by-decoration`, `--decorate-refs=refs/tags`, ref names; show `--numstat`, `--name-status`, `--stat`, `-z`, `-U<n>`, `--unified=<n>`, `--no-color`, `--find-renames`, `-M`, `--format=…`, `--pretty=…`, `-s`, `--no-patch`, object names; for-each-ref `--format=…`, `--sort=<field>` (never a `signature…` field), `--count=<n>`, `--points-at=<object name>`, `refs/heads`, `refs/remotes`, `refs/tags`; verify-commit `--raw`, object names. verify-commit is the one signature check: before it the helper reads `gpg.ssh.allowedSignersFile` from the user's own `~/.gitconfig`, then `~/.config/git/config` (`git config --file <file> --includes --path --get`, the first absolute answer), and the command gets, after the settings above, `-c gpg.program=<helper> -c gpg.openpgp.program=<helper> -c gpg.ssh.program=<ssh-keygen> -c gpg.x509.program=/nonexistent -c gpg.ssh.allowedSignersFile=<that file, else /dev/null> -c gpg.minTrustLevel=undefined`, where `gpg` and `ssh-keygen` are absolute trusted paths found in the helper's `PATH` and then `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/local/MacGPG2/bin`, `/usr/bin`, `/bin` (`/nonexistent` when none is), so they run as the user with the user's `HOME` and `GNUPGHOME` (keyring) and never with a program or signers file the repository names. `<helper>` is the helper's own executable (`/nonexistent` without a trusted `gpg`, and on Linux while the running helper's executable was replaced or deleted, until it restarts), with `DISPATCH_HELPER_GPG=<gpg>` in git's environment: run by git as `<helper> [--keyid-format=long] [--status-fd=1] --verify <file> -` (with `DISPATCH_HELPER_GPG` set, anything else, a helper start included, exits 2 without running gpg), it reads `<gpg> --dump-options` and runs `<gpg> --batch --disable-dirmngr --no-auto-key-retrieve --no-auto-key-import --no-auto-key-locate --verify-options=no-show-photos` followed by git's arguments, leaving out an option that gpg does not list; a gpg without `--disable-dirmngr` (1.x, 2.0) is not run (exit 2, git reports the failure). Command-line options win over the user's `gpg.conf`, so a configured key server, `auto-key-retrieve`, WKD, `auto-key-import` or `dirmngr-program` never starts `dirmngr` or fetches or imports a key: an unknown signer answers `ERRSIG`/`NO_PUBKEY`, and keys already in the keyring check as before; every other command keeps every signing program at `/nonexistent`. status, diff, log and show take `--` and then paths relative to `path`, none absolute and none with a `..` component (`diff` outside a repository, or naming a path outside the work tree, is an implicit `--no-index`). A ref name is one `git check-ref-format` allows (never starting with `-`; no `..`, `@{`, `~`, `^`, `:`, so no revision ranges). A format may not hold `%G…` (also `%+G…`, `%-G…`, `% G…`) or `%(signature…)` / `%(*signature…)` (signature checks run gpg); ref formats may peel tags (`%(*objectname)`, `%(objecttype)`). Records should end with `%x00`: `git commit` refuses a NUL in a message, while a message may hold 0x1E or 0x1F. The run is killed with its process group after 20 s: `status` -1, `output` "git took longer than 20 s". `limit` 0 is 2 MiB, above 8 MiB is 8 MiB; past it git is stopped, `truncated` is set, `status` is 0, and `output` ends after the last record end within the bound (NUL with `-z` or when a format holds `%x00`, else 0x1E when a format holds `%x1e`, else a newline). `output` is stdout when `status` is 0, else stderr (its first 64 KiB), lossy UTF-8 either way; a git ended by a signal is -1. Outside a repository git itself answers: 128 and its message for `rev-parse`, `status`, `log`, `show` and `for-each-ref`; `diff` without paths 129 and its usage, and `diff -- <a> <b>` compares the two files in the folder (`--no-index`). Commands run on two helper workers of their own, so slow ones never hold other jobs; a command waiting for one starts its 20 s when it runs; more than 16 waiting or running → `busy`. No `git` on the sanitized PATH → `unsupported` | files.git (override); stats.git (trait default) | E + producer errors |
| `stats.sample` | `{ plugin: string }` | `Sample` | files.sample (trait default); stats.sample (override) | E + producer errors |
| `stats.processes` | `{ plugin: string }` | `(Vec<Row>, bool)` | files.processes (trait default); stats.processes (override) | E + producer errors |
| `stats.disks` | `{ plugin: string }` | `Vec<Disk>` | files.disks (trait default); stats.disks (override) | E + producer errors |
| `plugins.reset` | `{ plugin: string; topics: string[] }` | `()` | files.reset (trait default); stats.reset (override) | E + producer errors |

### Held queues

`queue.*` on a harness without a native queue (Claude Code, Pi) address the host's queue store: one file per conversation (`~/.dispatch/state/queue/`, keyed by harness and session), shared by every helper of the account. A file is format 1; one whose items have attachments is format 2, which helpers before chat.attachments leave alone (they could not send it); format 1 files read as before. Ids (`q-` and 16 hex digits) and revisions are the store's, the same for every helper and client of the host, and outlive the helper. `queue.add` answers once the item is in the file; `chat.open` announces a non-empty stored queue (`chat.queue`) after the chat's readiness. The helper bound to the agent sends the head item once its claim is in the file; an item claimed by a helper that is gone becomes `uncertain`. A conversation without a session (a provisional binding) keeps its queue in the helper's memory only, as before. Errors: `storage` (the file could not be read or written, or is not private), `busy` (the item is being sent).

### Attachments

A client of `chat.attachments` (Features) uploads a file's bytes with `attachments.put` and names the stored copy in `chat.send` / `queue.add` `attachments`. Copies live at `~/.dispatch/attachments/<32 lowercase hex>/<name>` (`DISPATCH_TEST_ROOT` instead of `HOME` like the rest of `~/.dispatch`), `<name>` the upload's last path component with every run of characters other than `[A-Za-z0-9._-]` (spaces, quotes, shell metacharacters, bidi and line separators) one `_`, leading dots dropped, the extension kept, at most 255 bytes, `attachment` when empty (agents get it as a raw path; the reply's `name` is what the app shows): the folder is new for each upload (0700, created exclusively, never an existing one), the file 0600 and created exclusively, every level opened without following a symlink and checked to be this account's and private (native jobs `attachment.put`, `attachment.read`, and `attachment.clock` for the delivery index, system/attachment.rs). Folders whose newest time is older than a day are removed at helper start (the storage collection), except those a queue file (`state/queue/*.q`) names; nothing is removed at send time.

- `attachments` on `chat.send` / `queue.add`: at most 10 paths, each exactly `<attachments root>/<32 hex>/<name>` of an existing copy (read before anything is typed; an image by its first bytes), else `invalid_input` naming it. With attachments `text` may be empty; `command: true` or a side conversation's `session` → `invalid_input`. An absent or empty list is the operation as before.
- Delivery: Claude Code gets each image path as its own bracketed paste and the walk waits for its `[Image #n]` placeholder: a path Claude keeps as text (it read no image there) stays in the composer as that image's path and is never pasted again; one that shows nothing for five settled screens (about five seconds) goes as a path line with the text; anything else in the composer, once the screen settled, fails the send before Enter. Then the text, then Enter. Codex: the main TUI gets each image path pasted alone (single-quoted when it has other characters), then the text, then Enter; native input (owned sides, `thread/queue/add`, a queued steer) is `[{type:"text",text,text_elements:[]}, {type:"localImage",path}...]`. Pi and every file that is not an image: the text fallback, `text + "\n\n" + one path per line` (only the paths without text). Where a text that starts like a command is fenced (Claude Code, the Codex TUI, when no placeholder precedes it), only the typed text is: the path lines follow the closing fence, and an empty text is never fenced.
- Queued: a stored item keeps its attachments; its preview is `Text(text)` (none when the text is empty) then `{kind:"attachment", type:"image"|"file"}` each; it is not editable (`queue.update` with text → `invalid_input`); `queue.start` and the drain deliver it like `chat.send`. Codex rows preview `type: "localImage"`.
- History, for a client of `chat.attachments` only: a user record's `text` is what the user typed (or its fence) — the leading `[Image #n]` placeholders (at most one per image the agent attached) and stored paths, and the trailing fallback path lines after an empty line, removed; only paths under this helper's own attachments root count — and `blocks` gain `{kind:"image"|"file", path: string|null, text: name|null}` per attachment: the agent's images in order, then the paths. Codex local images and fallback lines carry their paths; Claude images (its transcript keeps only the data) get theirs from the conversation's delivery index (`~/.dispatch/state/attachments/<hash>.idx`, 0600, format 2, newest 200 sends: digest of the trimmed text, the image paths, and the Unix milliseconds the send started; an entry is added in memory when a send starts, kept and written once the send may have reached the agent, dropped for a refusal). A record takes the latest send of its text and image count that started before it (within 10 minutes): sends of a conversation follow one another, so repeated texts (an image alone has none) each get their own, whatever page they come in. Without a match `path` and `text` are null. The index file is read only for such a client whose page has an unnamed image. For every client, a Claude Code `<pasted_content id="…">` span (2.1.330 records some pastes so) is its pasted text, and a record that had one loses its surrounding line breaks; this happens before the steps above. Every other client gets user records (`chat.page`, `chat.open`, `chat.records`, `chat.archive`) byte for byte as before: `[Image]` lines and placeholders in `text`, no attachment blocks; `attachments` on its `chat.send` / `queue.add` → `invalid_input`.

## Features

Opt-in behaviour a client names in `hello.params.features` (helper/core/src/dispatch/features.rs; hand-maintained, not generated). Unknown names are dropped; the reply's `features` lists the accepted ones. A client that names none gets exactly the pre-feature replies. The Mac names `terminals.coalesce`, `chat.attachments`, `screens.host`, `terminals.follow`, `requests.backlog`, `memberships.append` and `chat.limits`, and `terminals.window` only with `HelperSession.outputWindow` set (Settings › Experimental › Slow connection mode; off by default), and its SSH greeting probe adds `login.release` (the iPhone names most of those too, with its own list: docs/ios.md, Helper contract); its replay compares a hello without its features, so recordings made before it named any (pre-feature replies) still replay. Features change neither the wire schema id nor any output for other clients of the same helper, except `sizes.steady` and `topology.bound`, which set how the helper drives tmux for all its clients once one names them.

| Feature | Effect for that client |
| --- | --- |
| (any feature) | The hello reply's `account` may add `login_home`: `$HOME` as the user's login environment sees it (the login shell's, which a `--remote --stdio` helper probes with its PATH; else the helper's own environment), only when it is an absolute path other than the passwd `home`. |
| `stdio.liveness` | Only for a `--remote --stdio` helper without the login wrapper (otherwise dropped from the accepted list): when this client has sent nothing for 45 s, the helper ends as if its stdin had closed, so a connection whose close never arrives (NAT, port forward) does not keep a helper serving the same phone. The client sends a frame every 15 s: its `echo` latency ping, or another request in its place (the phone skips the ping on the ticks its stats requests go out, and does not wait for a ping's answer before the next). In its frugal mode (Low Power Mode, Low Data Mode) the phone's stats requests go every 30 s and it skips the ping between them too, so a frame comes every 30 s; a stats sample cancelled after the ping skipped its tick sends that tick's `echo` then. Around a change (a connection's first tick) a gap can reach about 30 s, still under the 45 s limit. Only time the helper listens counts: while it has read interest off on this client (its replies past the `requests.backlog` bound, or any other reason it stops reading), no deadline runs, and when it reads again the silence before the pause continues where it stopped. A liveness client also gets `requests.backlog`, so a flood of output to it never stops its pings from being read. `DISPATCH_STDIO_LIVENESS_SECONDS` (2 to 600) overrides the limit for tests. |
| `terminals.integration` | `terminals.create` of a default shell takes `integration` (default true). With it the helper writes the shell's startup files (zsh ZDOTDIR wrapper, bash ENV rcfile) into a private directory before the spawn, one `mkdir` and one `write` job each through the disk workers. `false` writes none: the client's `environment` carries the integration (the Mac app sends Ghostty's `ZDOTDIR` or `ENV` and its launch functions, so those files were never read; it sends `false` only when Ghostty's integration went in, never for Apple's `/bin/bash`), the command and fish's inline functions stay the same, and the shell is spawned at once. SSH login shells and remote helpers keep the default. In tmux a default shell (no `launch`, no `command`) is created like `tmux new-window`: the server's `default-command`, else a login `default-shell`, with the prepared command's environment as `-e` pairs, less what only the prepared shell consumes (`SHELL`, `ENV`, `BASH_ENV`, `HISTFILE`, `GHOSTTY_BASH_*`, `DISPATCH_SSH_BASH_*`) and with its removals set empty; the prepared command itself runs only when no `default-command` is set and `default-shell` is that shell. |
| `launch.names` | `terminals.create` with `launch` names the new tmux window (`new-window -n`, so tmux does not rename it after the launcher) or herdr tab (`tab.rename`) after the agent: `claude`, `codex`, `pi`. Splits keep their window's name. The name travels to the multiplexer as `DISPATCH_LAUNCH_NAME` on the launch command and never reaches the program's environment. |
| `terminals.coalesce` | `terminal.output` notifications of one stream and terminal are held for at most 4 ms and joined up to 60 000 bytes (inline frames); any other message for that client releases held output first, so order is kept. 50 MB of `yes` through a tmux window on macOS: 2.86 M frames and 270 MB on the wire without it, 6 085 frames and 79 MB with it. |
| `multiplexers.versions` | `multiplexers.list` rows also carry `installed` (bool; null for a kind with no program of its own, e.g. native), `version` (the first line's last word of `tmux -V` / `herdr --version`, run with the helper's resolved PATH, 3 s limit) `paste_state` (tmux only: whether it reports bracketed-paste state, 3.7 and later) and `running` (whether its server runs for this user, probed without starting one: tmux `-N list-sessions` on the default socket, `herdr status server` on the configured socket; false when not installed, null when unknown). `backends.open` for herdr starts a server, so a client checks `running` first. |
| `terminals.activity` | Operation `terminals.activity {}` (no params; any → `invalid_input`) → `[{node, key, kind, time_ms}]` by node: when the server last saw activity in a published node (not detached), as its multiplexer reports it; `key` is the node's topology key (node ids are per connection), `kind` its topology kind, `time_ms` Unix milliseconds. tmux: one row per window (`kind` `tab`), `#{window_activity}` (the last output in any of its panes, whole seconds), read by one `list-windows -a` per opened backend through the helper's existing control client; tmux keeps no per-pane time. herdr 0.9.5 and native report no times (no rows). A multiplexer that cannot answer (its client just ended) adds no rows; the reply never fails for it. Each multiplexer's grant applies (`tmux.pane`, `herdr.*`); the operation itself needs `backend.register`. Nothing is asked of tmux for other clients. |
| `projects.recent` | Operation `projects.recent {limit?: 1..200, default 30}` → `[{path, time_ms, agents, exists}]`, newest first: folders named by the agents' own session stores under `CLAUDE_CONFIG_DIR` (else `~/.claude`) `projects/*`, `CODEX_HOME` (else `~/.codex`) `sessions/Y/M/D`, `PI_CODING_AGENT_DIR` (else `~/.pi/agent`) `sessions/*`; reads the first lines of at most 400 session files per agent (native job `projects.recent`); grant `agent.inspect`. |
| `chat.list` | Operation `chat.list {}` → one row per agent-bound terminal, by terminal id: `{terminal, session, binding, key, label, name, cwd, busy, attention, activity, title, state_error, preview, time_ms, history_error, waiting, reply_ms}`; `preview` is the newest non-empty assistant text (trimmed, at most 280 characters, then …), `time_ms` the newest record's time of any kind (a tool result, a native command's output such as `/model`, a compaction notice, a prompt), `reply_ms` when the agent last answered: the time of the record `preview` came from, or of the newest turn end when that is later (an interrupt), null when neither is known; a message written twice in a row (Codex's `item_completed`, then its `response_item` a few milliseconds later) answered when first written, the time the chat's page gives it, so a client that marks what it showed as seen sees nothing newer; a client deciding whether a row has news compares `reply_ms`, `time_ms` orders rows. `waiting` whether an approval or blocking question of the conversation is open (published and not yet answered or closed), sampled after the harness calls. `title` is the agent's own name for the conversation (`chat.state`'s), else the title the list read found (Claude's title records). The harness's list read (`Harness::overview`), then `chat.state`. Claude and Codex read only the transcript's end (core `tail.rs`): one stat when the file's device, inode, size and modification time are unchanged since the last read; for a file that grew, its new complete lines (the 64 bytes before them must be as read, else the file is read as new); else its last 256 KiB, then the bytes before them (each read as long as all before it) until the newest assistant text is found and, for Claude, a title (at most 1 MiB once the text is found), at most 4 MiB, or the start of the file. A read takes the size its stat found: lines appended meanwhile, and an unfinished last line, wait for the next read, so a busy transcript never fails the row. It leaves open chats as they were: no page, cursor generation, live cache, `chat.state` or re-sent cards (Claude), no rollout follow or published questions (Codex; its `chat.state` part still reads the recent page, as `chat.state` does, while no App Server channel serves the conversation or its model is unknown). Pi's row is its recent page, as `chat.page` reads it (Pi's tree needs the bridge's leaf to pick the shown branch). A missing transcript is an empty row; `history_error` is the read's error. Grant `agent.inspect`. |
| `agents.activity` | `agent.changed` on this client's `backends.open` subscriptions whenever what a `chat.list` row shows of one of that backend's bound agents changes, so the client asks `chat.list` again instead of polling it: params `{terminal, summary: {waiting, busy, activity, revision, time_ms, reply_ms}}`. `busy` and `activity` are `chat.state`'s as the harness last published them; `waiting` is `"interaction"` while an approval or blocking question of the conversation is open, else the agent's own dialog kind (`State.dialog`, e.g. Claude's `permission prompt`), else null; `time_ms` and `reply_ms` are the row's (above) as of the last change the harness read; `revision` counts this terminal's notifications (from 1 for each conversation). At most one per terminal per 500 ms: changes within that window are held and told once as they ended (a change undone in it is not told). Sources: Claude's registry `status`/`waiting` (its watch on `~/.claude/sessions/<pid>.json`, kept while listed) and a transcript append that changes the row's answer, `reply_ms`, the newest turn start or the title (the transcript's watch, read as above; a tool result alone does not); Codex's published state and its rollout's appends (a watch per listed rollout); Pi's published state only (no transcript watch: the client's poll covers it). The multiplexers' own `agent.changed` (a binding changed) reaches this client with the summary it was last told instead of the empty one. Nothing is watched, read or timed for it while no client of the feature has a backend open; a harness's watches of an agent end at their next event after it is no longer listed. Other clients get `agent.changed` as before (binding changes, `Summary` with its defaults). |
| `chat.limits` | Operation `chat.limits {terminal, session?}` → `[{name, used, resets_at}]`: the usage windows the agent reports now (`name` `five_hour`, `seven_day` or, for another length, `window_<minutes>`; `used` a whole percent, `resets_at` Unix seconds), empty when it reports none; other agents `unsupported`. Grant `agent.inspect`. Claude: sets a `statusLine` running `<helper> hook claude <route>` (this helper's hook route, so the run comes back to the helper that asked even where another helper of the account, the Mac's beside a phone's, binds the same agent: a route named on the command line wins the hook's routing) in the session folder's `.claude/settings.local.json`, takes that session's run (a hook message with no `hook_event_name` and a `workspace` object) and restores the file (docs/security.md, Agent limits); also needs `hooks.configure` and the agent's hooks on. Errors: `expired` (no run within 5 s), `unavailable` (the folder has its own status line), `busy` (a read of that folder is under way), `settings`, `changed`, `io`. Codex: `account/rateLimits/read` on the session's App Server (the `rateLimits` bucket, its `primary` and `secondary` windows named by length); where that fails, the newest `token_count` with `rate_limits` in the last MiB of the rollout; else the App Server's error, or none for an account without a ChatGPT sign-in. |
| `chat.limits.rows` | Operation `chat.limits.rows {terminal, session?, read?: string}` → `{source, rows: [{label, detail, value, used}]}`: which Pi limits extension reports the session's provider (`source`, null for none) and, with `read` naming it, its rows; `used` a whole percent or null. Grant `agent.inspect`. Other agents `unsupported`. Not in use yet: no client names it, and the bundled bridge does not answer its `limits` method. |
| `chat.attachments` | Operations `attachments.put {name: string, bytes: bytes}` → `{path, name, kind: "image"\|"file", size}` (grant `agent.submit`; at most 8 MiB, empty → `invalid_input`; `path` ends in the stored name (Attachments); `name` is the upload's last path component without control, bidi and line separator characters, at most 255 bytes (the stored name when nothing is left), for the app to show; `kind` `image` when the bytes start with a PNG, JPEG, GIF or WebP signature and the name has the matching extension, `.png .jpg .jpeg .gif .webp` in any case) and `attachments.read {path}` → `{bytes, size}` (grant `agent.inspect`; a path not of the stored shape, a symlink, another account's or a shared file → `invalid_request`; gone → `not_found`). `attachments` on `chat.send` and `queue.add` (Attachments; from another client `invalid_input`); user records with their attachments as blocks in this client's history pages and updates (Attachments), the delivery index read for them. |
| `memberships.append` | `memberships.move` of a herdr tab within its workspace without `before` puts it after the workspace's last tab (`tab.move` `insert_index` one past the last tab: herdr inserts before the tab at that index, counting the moved tab where it is). Other clients keep the last tab's index, which puts the tab before the last tab, as the Mac's recordings expect. `memberships.reorder`, tmux, native and herdr workspaces are unchanged. |
| `interaction.options` | `interaction.opened` carries every choice the producer offers. Claude approvals add choice id `Session` (label "This session", detail names the rules) after Allow, Deny, Terminal when Claude's `permission_suggestions` hold allow rules; `interactions.answer` with its index allows and applies those rules with destination `session` (until Claude exits). Codex 0.162 refuses `updatedPermissions` in PermissionRequest hooks, so Codex offers no session choice. Other clients never see `Session` choices. |
| `screens.host` | The client publishes no screens (`terminals.publish`) for the tmux and herdr terminals it attaches (`terminals.attach`, `terminals.create` with a size): the helper reads them from the multiplexer itself, as the queue drainer does, for its prompt watcher, sends, menu walks and the model picker. tmux: one `capture-pane` batch (visible screen with wrapped rows joined, the cursor row with attributes for the faint tail, the cursor) through the helper's control client; herdr: a read-only `herdr terminal session observe` stream drawn into a cell grid, started on the first read. Both run only while the terminal is read (a reader waiting, or a read within 2 s) and are paced: a screen is taken once the pane has been quiet for 100 ms, or 500 ms after the first output of a run that never pauses (a spinner: two captures a second), and at once for a read while no current screen is shown (herdr: a read that asks for no change gets the last frame drawn). A publication wins: once any client (one without this feature, such as an older iPhone app) publishes a screen for the terminal, only published screens are read until that client's attach of it ends or the client disconnects (one that published without attaching: until it disconnects); host reads then resume. Native terminals have no host source and keep using published screens. Nothing changes for other clients: without a `screens.host` attach a helper reads only published screens. |
| `terminals.follow` | Operation `terminals.follow {terminal, following, subscription?}` → null, on the client's own attach subscription of `terminal` (`terminals.attach`, or `terminals.create` with a size), found as `terminals.input` finds it: `subscription` names one of them, else the client must have exactly one; otherwise `invalid_input`, as for other params. Grant: `terminals.attach`'s (`backend.register` and the multiplexer's, `tmux.pane` / `herdr.rpc`, `herdr.terminal`). Every subscription follows until it says otherwise, so a client that never calls it sees no difference. `following: false` holds that subscription's `terminal.output` and `terminal.stderr`: they are dropped, not buffered; only multiplexers that can repaint hold (tmux, herdr; native → `unsupported`). Everything else goes on while held: `terminals.input` and its `terminal.input_window` credit, `terminal.exit`, `terminal.scroll`, topology, chat records and state, the prompt watcher and the helper's own screen reads (`screens.host`, `terminals.ready`), and other subscriptions of the same terminal (another client's, the iPhone's next to the Mac's) get their output as before. `following: true` after that asks for a whole repaint for that subscription alone and answers once it is queued; the repaint arrives as one `terminal.output` on that subscription, and until it does the subscription stays held, so no output older than the repaint reaches it after it and none newer before it. tmux: the capture of the restore after `%pause` (the whole history, `\ec` first, so the client's scrollback is complete again) through the helper's control client, with no gap or filter reset in the shared stream; a resize racing it is captured again after a relist, twice at most, then `error`. herdr: the controller asks for its own size again (`terminal.resize`), which herdr answers with a full frame; changes before it are dropped for every subscription (the full frame replaces them), every other subscription gets that frame as ordinary output, and the asking one gets it after `\e[?1049h\e[?7l`. A failed repaint answers the error and leaves the output held (attach again for a fresh screen). `false` again while a repaint is coming keeps the output held, and that repaint reaches nobody; repeating the current state is a no-op. Ending the subscription (cancel, attach end, disconnect) forgets its hold. |
| `requests.backlog` | The helper keeps reading and answering this client's requests while output to it is backed up. Without it (every recorded client), a client whose output queue (four frames) is full is not read at all, and output backpressure also pauses its read side with the multiplexers', so keystrokes, cancels, `terminals.follow false` and pings wait behind everything already in the pipe (over SSH: sshd's channel window and the TCP buffers, megabytes; an `echo` measured 78 s at 2 Mbit, 600 ms RTT, 3 % loss). With it requests are read and run during such a flood (input reaches the multiplexer, a cancel or a hold applies at once); their replies still queue behind output already admitted, and pass output not yet admitted as always (a reply passes unrelated bulk bytes, never a semantic notification). Bound: the helper stops reading the client while 256 replies and other non-output messages, or 1 MiB of them, wait unadmitted (one larger reply goes through whole), and reads again once they drop below. The multiplexers' backpressure is unchanged (tmux `%pause`, herdr, every non-client read paused while any client's queue is full). Implied by `stdio.liveness` and `terminals.window`. |
| `terminals.window` | Output window: at most W = 256 KiB of `terminal.output` payload bytes (repaints included) admitted to this client and not yet acknowledged; acknowledged with operation `terminals.ack {terminal, bytes, subscription?}` → null, per attach subscription (found as `terminals.follow` finds it: `subscription` names one of the client's subscriptions of `terminal`, else its only one; more than one without it → `invalid_input`). Bytes count when the last frame of their notification is admitted (a coalesced notification counts what it joined); an ack of more than the subscription has outstanding counts as all of it, and one for a subscription that ended (cancelled, answered, detached; its outstanding output went with it, since the client drops whatever arrives for it afterwards) is a no-op (addressed by terminal, a late ack after the client attached the terminal again counts against the new subscription, at most what that one has outstanding). At W or more outstanding the client's further output waits in the helper (replies pass it) and the helper applies the backpressure of a full queue: the multiplexers are paused (tmux `%pause`, herdr), output is never dropped, and `terminals.follow` holds keep working (held output is not sent, so not counted; the repaint of following again counts in full and may take the client past W). The client acknowledges what it handed to its terminals, rendered or not, naming the subscription, in batches well under W, and must not leave bytes pending indefinitely, since the window is the client's and several quiet subscriptions can add up to W (the Mac: 64 KiB per subscription while it streams, a subscription quiet for 100 ms whole, everything once 128 KiB are pending; `HelperOutputWindow`). Why 256 KiB: a reply then waits behind at most about a second of output at 2 Mbit/s instead of the megabytes SSH and TCP buffers hold, while throughput stays at W per round trip (26 Mbit/s at 80 ms RTT, 3.5 Mbit/s at 600 ms), more than a terminal can show. Measured (2026-10-28, `yes` in a visible tmux pane over SSH shaped to 2 Mbit/s, 600 ms RTT, 3 % loss): an `echo` during the flood 12.8 s with the window, 74.8 s without; loss holds TCP far below the link rate there, so a lossy link would want a smaller W. Implies `requests.backlog` (the acks must be read while the window pauses the multiplexers). A client that does not name it gets no window and no `terminals.ack`. |
| `sizes.steady` | Sizing a tmux terminal (`terminals.attach`, `terminals.resize`, `terminals.create` with a size) resizes its window alone. tmux counts a control client for every window of its session once it has sized one window, with its own size (80x24 until set) wherever it gave no per-window size, so under `window-size latest` the session's current window, and with no other client every window, took 80x24 and redrew (tmux's `#{window_activity}` then read "now" for all of them). With the feature, before the control client's first `refresh-client -C @window:WxH` the helper sends `refresh-client -C WxH` with the session's current window size, which leaves the other windows as they are. The control client is the helper's, so once one client names it, every client's sizing through that helper keeps the other windows. tmux only; herdr and native size each terminal alone. |
| `topology.bound` | A tmux backend's first topology waits until the helper's agent discovery has looked at each of its local terminals (its process checks, some milliseconds per terminal), at most 1 s, so it names the agents already running: without it a new helper's first topology lists their panes unbound and a later one binds them, as recorded clients expect. The `backends.open` completion waits with it (a topology reaches the client before its completion). Later topologies and backends that published once never wait. Like `sizes.steady` the setting is the helper's: once one client names it, every client of that helper gets the held first topology. tmux only; herdr and native publish as before. |
| `login.release` | Only for a `--remote --stdio` helper without the login wrapper (otherwise dropped from the accepted list, so no other helper's hello changes): operation `login.release` (Operations). The Mac's SSH greeting probe names it, and sends it once the app verified the probe's greeting; the iPhone does not. |
| `notify.pace` | Operations `notify.pace {ms}` → null and `chat.background {subscription, background}` → null. Neither needs a grant (each changes only when this client's own notifications are sent); unknown params, a missing field or `ms` above 600000 → `invalid_input`. Pacing is off on every connection until `notify.pace` with `ms` above 0; then the helper holds this client's *lazy* notifications (helper/pacing.rs) and sends them, in the order produced, right before the next message it sends this client anyway (a reply, terminal output, an urgent notification), when the client's next frame arrives (any request or cancel: its link is awake), or `ms` after the first of them was held, whichever comes first; past 1 MiB held they all go at once. `ms` 0 sends what is held and turns pacing off; another `ms` moves the deadline of what is held. **Lazy**: `agent.changed` whose `summary.waiting` and `summary.busy` are what this subscription was last given for the terminal (an activity text, a new answer, `time_ms` and `reply_ms`, a binding change; the first summary of a terminal since pacing went on is compared with idle and not waiting), so a turn starting or ending, an approval or question opening or closing, and the agent's own dialog go at once; a `topology` that differs from this subscription's previous one only in the `name` of terminal nodes (pane titles: a tab or space name, a cwd, a size, a binding, a layout, a node added or gone go at once, and so does a subscription's first topology since pacing went on, which has none to compare with); `chat.records` and `chat.state` of a subscription marked with `chat.background {subscription: <the chat.open request id>, background: true}` (until `false` or its end; an id that is not an open request of this connection marks nothing; marks stay while pacing is off and act once it is on). Everything else is urgent: replies, `terminal.*`, `interaction.opened`, `chat.queue`, `backend.opened`, `clipboard`, a chat in front. **Order**: the client receives its notifications in the order the helper produced them; nothing overtakes a held one. A held snapshot that a later one supersedes is dropped and the later one takes its own place in the order: `agent.changed` of the same subscription and terminal, `topology` of the same subscription, `chat.state` of the same subscription (lazy or urgent alike). `chat.records` are never dropped. A subscription that ends (cancelled, answered) takes its held notifications with it. The helper reads its clock only while it holds something for a paced client. No other client's notifications change. |

## Producer error inventories

These are literal codes in each producer; native error codes/details and platform IO failures can also be passed through.

| Producer | Literal codes |
| --- | --- |
| harnesses/claude | `changed`, `exited`, `expired`, `hook`, `identity`, `input`, `invalid`, `io`, `json`, `limit`, `menu`, `missing`, `question`, `session`, `settings`, `shape`, `side`, `state`, `terminal_draft`, `transcript`, `unsupported` |
| harnesses/codex | `busy`, `capacity`, `changed`, `channel`, `closed`, `command_arguments`, `endpoint`, `environment`, `goal`, `history`, `hook`, `identity`, `input`, `io`, `json`, `menu`, `models`, `native`, `not_found`, `process`, `question`, `queue`, `removed`, `side`, `socket`, `stale`, `thread`, `timeout`, `tool`, `turn`, `unsupported` |
| harnesses/pi | `attention`, `changed`, `command_arguments`, `deadline`, `history`, `install`, `io`, `may_have_sent`, `menu`, `models`, `native`, `not_found`, `not_sent`, `setup`, `side`, `state`, `terminal_draft`, `unsupported` |
| multiplexers/herdr | `busy`, `closed`, `expired`, `herdr`, `raw_input`, `uncertain` |
| multiplexers/native | `agent_changed`, `backend_unavailable`, `busy`, `control_process_unavailable`, `destination_unavailable`, `expired`, `foreground_missing`, `input_closed`, `input_unavailable`, `io_failure`, `layout_app_owned`, `process_identity_invalid`, `process_identity_missing`, `process_missing`, `scrollback_app_owned`, `uncertain` |
| multiplexers/tmux | `expired`, `invalidFrame`, `malformed`, `scrollback_app_owned`, `stale`, `tmux`, `uncertain`, `unsupported` |
| plugins/files | `busy`, `cancelled`, `changed`, `exists`, `internal`, `invalid_request`, `is_directory`, `limit`, `not_directory`, `unsupported` |
| plugins/stats | `stats_busy`, `stats_invalid`, `stats_output` |

## Updates

The UI adapter resolves Binding -> terminal/session before publication and filters recipients by the open observer. Terminal Output/Exit follow terminal observers; chat updates follow the exact session. Client is an internal verified-client observation that schedules mux probe, not a wire payload.

| API variant | API payload | Wire notification | Wire fields |
| --- | --- | --- | --- |
| `Topology` | `Topology { backend: Id, nodes: Vec<Node>, layouts: Vec<Layout>, focus: Option<Id>, }` | `topology`; for a client that named `notify.pace`, a `backends.open` subscription is never sent a topology equal (byte for byte) to the last one it was sent (tmux is read again after every `%window`, `%layout-change`, `%session` or `%subscription-changed` notification, also when nothing a topology carries changed: a pane's command or a refused change; helper.rs `Updates`); its first is always sent, also when another subscription has it. Other clients get every topology read, equal or not: the Mac confirms a moved split divider by the next one (`Workspace.resizeSplit`) | backend, nodes, layouts |
| `Output` | `Output { terminal: Id, bytes: Vec<u8>, }` | `internal only` | not published |
| `Restore` | `Restore { terminal: Id, token: u64, bytes: Vec<u8>, }` | `terminal.output` to the one held subscription that asked with `token` (feature `terminals.follow`); counts toward a `terminals.window` client's window like any output | terminal, bytes |
| `Stderr` | `Stderr { terminal: Id, bytes: Vec<u8>, }` | `internal only` | terminal, bytes |
| `Exit` | `Exit { terminal: Id, status: Option<i32>, }` | `terminal.exit` | terminal.exit, terminal, status |
| `Agent` | `Agent { terminal: Id, summary: Summary, }` | `agent.changed` | agent.changed, terminal, summary (an `agents.activity` client: the list summary, Features) |
| `Overview` | `Overview { binding: Binding, overview: Overview, }` | internal only: what a listed conversation's row shows changed (`Harness::listen`); `agent.changed` to `agents.activity` clients (Features) | not published |
| `Client` | `Client { terminal: Id, process: Process, }` | `internal only` | not published |
| `Candidate` | `Candidate { terminal: Id, process: Option<Process>, }` | `internal only` | not published |
| `Records` | `Records { binding: Binding, records: Vec<Record>, }` | `chat.records` | chat.records, terminal, session, records |
| `History` | `History { binding: Binding, page: Page, }` | `chat.records` | chat.records, terminal, session, records, replace, earlier |
| `State` | `State { binding: Binding, state: State, }` | `chat.state` | chat.state, terminal, session, state |
| `Queue` | `Queue { binding: Binding, items: Vec<Queued>, error: Option<Error>, }` | `chat.queue` | terminal, session, items, error, chat.queue |
| `Interaction` | `Interaction { binding: Binding, interaction: Interaction, }` | `interaction.opened` | interaction.opened, terminal, session, interaction |
| `Clipboard` | `Clipboard { bytes: Vec<u8>, }` | `clipboard` | clipboard, bytes |
| `Scroll` | `Scroll { terminal: Id, offset: u64, max: u64, viewport: u32, }` | `terminal.scroll` | terminal.scroll, terminal, offset, max, viewport |

## Encoded records

Fields here come from the production encoder and API definitions. Nullable fields are emitted as null; fields are not normalized by the app.

| Type | Fields / API types |
| --- | --- |
| `Metadata` | `kind: FileKind`; `size: u64`; `device: u64`; `inode: u64`; `modified_ns: i128`; `changed_ns: i128` |
| `Grid` | `columns: u16`; `rows: u16` |
| `Screen` | `text: String`; `cursor: (u32, u32)`; `faint_tail: bool` |
| `Summary` | `waiting: Option<String>`; `busy: bool`; `activity: Option<String>`; `revision: u64` (an `agents.activity` client's `agent.changed` adds `time_ms: Option<i64>`, `reply_ms: Option<i64>`, written field by field: no record layout) |
| `InputWindow` | `terminal: Id`; `credit: u32` |
| `Record` | `id: String`; `turn: Option<String>`; `kind: RecordKind`; `text: String`; `title: String`; `output: String`; `blocks: Vec<Block>`; `completed: bool`; `exit_code: Option<i32>`; `patch: Option<String>`; `documents: Vec<Document>`; `tool: Option<Tool>`; `inline_reasoning: bool`; `time_ms: Option<i64>`; `position: Option<FilePosition>` |
| `Tool` | `kind: String`; `title: String`; `symbol: String`; `summary: String`; `input: String`; `language: String`; `directory: Option<PathBuf>`; `failed: bool`; `read: Option<ToolRead>`; `search: Option<ToolSearch>`; `shell: Option<ToolShell>`; `children: Vec<Record>`; `orchestration: bool`; `patch: bool`; `confirmed_result: Option<String>`; `additions: u64`; `deletions: u64` |
| `ToolRead` | `path: String`; `selection: ReadSelection`; `source: bool` |
| `ToolSearch` | `pattern: String`; `paths: Vec<String>`; `filters: Vec<String>`; `standard_input: bool` |
| `ToolShell` | `command: String`; `kind: String`; `swift_tests: bool` |
| `Document` | `path: String`; `kind: Option<DocumentKind>`; `diff: String`; `workdir: Option<PathBuf>` |
| `Error` | `code: &'static str`; `message: String` |
| `Page` | `records: Vec<Record>`; `earlier: Option<String>` |
| `Snapshot` | `generation: String`; `session: Option<String>`; `version: Option<String>`; `initial: bool`; `caught_up: bool`; `invalidated: bool`; `awaiting_creation: bool`; `file: Option<FileIdentity>` |
| `FileIdentity` | `device: u64`; `inode: u64` |
| `FilePosition` | `file: FileIdentity`; `offset: u64` |
| `State` | `busy: bool`; `activity: Option<String>`; `model: Option<String>`; `model_label: Option<String>`; `effort: Option<String>`; `usage: Option<String>`; `goal: Option<String>`; `draft: Option<String>`; `attention: Option<String>`; `leaf: Option<String>`; `dialog: Option<String>`; `title: Option<String>`; `version: Option<String>`; `pending: bool`; `compacting: bool`; `service_tier: Option<String>`; `mode: Option<String>`; `agents: Vec<Agent>`; `shells: Vec<Shell>` (only when non-empty) |
| `Agent` | `id: String`; `kind: String`; `name: Option<String>`; `tokens: Option<u64>`; `started_ms: Option<u64>` |
| `Shell` | `id: String`; `name: Option<String>`; `command: Option<String>`; `started_ms: Option<u64>` |
| `Choice` | `id: String`; `label: String`; `detail: Option<String>` |
| `Prefix` | `key: Option<String>`; `repeat_ms: Option<u64>`; `bindings: Vec<PrefixBinding>`; `prefix2: Option<String>` (tmux: `prefix`, `prefix2` and `repeat-time` as the node's session sees them, its own options else the global ones; `prefix2` None when `None`; bindings from `list-keys -T prefix`) |
| `PrefixBinding` | `key: String`; `command: String`; `repeat: bool` |
| `Question` | `id: String`; `header: String`; `text: String`; `secret: bool`; `options: Vec<Choice>`; `multiple: bool`; `custom: bool`; `blocks: Vec<Block>` |
| `Interaction` | `id: String`; `key: Option<String>`; `approval: bool`; `blocking: bool`; `questions: Vec<Question>`; `turn: Option<String>`; `record: Option<String>` |
| `Menu` | `choices: Vec<Choice>`; `current: Option<String>`; `default: Option<String>` |
| `Queued` | `id: String`; `mode: Mode`; `revision: u64`; `preview: Vec<Preview>`; `editable: bool`; `editing: bool`; `paused: Option<Pause>`; `error: Option<Error>` |
| `Sample` | `boot: String`; `cpu_present: bool`; `cpu: Option<f64>`; `cores: Vec<f64>`; `load: Vec<f64>`; `memory: Option<(u64, u64)>`; `swap: Option<(u64, u64)>`; `received_per_second: Option<f64>`; `sent_per_second: Option<f64>`; `uptime: f64` |
| `Row` | `pid: u32`; `start: Option<String>`; `name: String`; `cpu: Option<f64>`; `rss: Option<u64>` |
| `Disk` | `identity: u64`; `paths: Vec<PathBuf>`; `total: u64`; `available: u64` |
| `Entry` | `name: String`; `kind: FileKind`; `size: u64`; `modified_ns: i128`; `target: Option<FileKind>`; `mark: Option<String>` |
| `Listing` | `path: String`; `entries: Vec<Entry>`; `truncated: bool` |
| `FolderSummary` | `files: u64`; `folders: u64`; `bytes: u64`; `truncated: bool` |
| `Packed` | `archive: String`; `entries: u64`; `files: u64`; `folders: u64`; `bytes: u64`; `size: u64`; `skipped: u64` |
| `Transfer` | `transfer: String`; `staging: String` |
| `Progress` | `bytes: u64` |
| `Unpacked` | `entries: u64`; `bytes: u64`; `replaced: u64`; `kept: u64`; `skipped: u64` |
| `Git` | `status: i64`; `output: String`; `truncated: bool` |
| `Install` | `edits: Vec<Edit>`; `restart: bool`; `installed: bool`; `optional: bool`; `reload: Option<String>`; `trust: Option<String>` |
| `Layout` | `container: Id`; `full: Split`; `visible: Split`; `focus: Option<Id>` |

Field contracts from the API:

- `Record.inline_reasoning`: Producer-defined presentation; never inferred from an ID prefix by the app. Claude's and Pi's thinking set it (shown in the thread, folded into the turn's steps once it ends on a reply); Codex's reasoning summaries do not.
- `Record.position`: Transcript source position; prompt acknowledgement compares this independently of clocks.
- `ToolShell.kind`: Common display category, such as build, test, search, or wait.
- `Snapshot.session`: Native session id and harness version from the transcript header.
- `State.model_label`: Display label for `model` from the producer's verified catalog or menu; None shows the model id. c1654cc ChatModelPicker.swift:74-115.
- `State.usage`: c1654cc ChatUsage JSON: {info:{total_token_usage:{input_tokens,output_tokens},last_token_usage:{total_tokens},model_context_window,total_cost_usd,subscription}}; missing counters remain absent. Pi: the session's totals as its footer adds them up (input and output without cache reads and writes), `subscription` true when the model is used through one (the cost is then what the tokens would cost).
- `State.attention`: A prompt only Terminal can answer (an agent's menu over its input, an approval its TUI asks itself), or a connection to the agent that broke; cleared when it closes or the turn ends. A turn that ends in an error does not raise it: Codex's error is a `Notice` record before the turn's end (id `turn-error:<turn>`, live from the followed rollout and on reload).
- `State.leaf`: Selected native transcript entry; c1654cc ChatCoordinator.swift:846.
- `State.dialog`: Native dialog kind when Terminal is waiting; c1654cc PiBridge.swift:49-60.
- `State.title`: Native session title; c1654cc ChatCoordinator.swift:888 (session.title = state.name).
- `State.version`: Running agent's native version (Claude registry, Codex CLI); the app keeps it per session, c1654cc ChatCoordinator.swift:1106,1234; old claude.rs:207.
- `State.pending`: The native side holds accepted input it has not consumed yet (steer/follow-up).
- `State.compacting`: Codex native context compaction is running (`contextCompaction`, from `item/started` until `item/completed`); the app keeps its own caption. No compaction hooks are installed or consumed. A conversation/process change or native thread closure clears this state.
- `State.service_tier`: Native service tier (Codex /fast); c1654cc ChatCommands.swift:418-458 (serviceTier).
- `State.mode`: Native collaboration mode, including the acknowledged /plan setting.
- `State.agents`: Running subagents, oldest first (Claude and Codex SubagentStart until SubagentStop). They can outlive the turn that started them (background agents). A helper hears only the hooks sent while it runs, so for Claude the session's transcript fills in the agents no SubagentStart reached it for (a helper started later: a phone's, after it reconnected): an `Agent` (earlier `Task`) call runs until its result, and one whose result launched it in the background (`toolUseResult.status` `async_launched`, naming its `agentId`, else the result text's `agentId:` line) runs under that id until the `<task-notification>` naming it (by `<task-id>` or `<tool-use-id>`) or a successful `TaskStop` naming it; one launched before the transcript's first page runs from its result. Such an agent carries the call's `subagent_type` as `kind` ("general-purpose" when the call names none, "agent" when the call lies before the page), its `description` as `name` and the call's time as `started_ms`; a background one (its agent id known) joins the running agents as a SubagentStart would have made it, so its `agent-<id>.jsonl` is followed for its `tokens`, and leaves when the transcript ends it (a foreground call has no id yet, so no `tokens`); one is the hooks' when its agent id is theirs or its call is the `toolUseId` of a hook agent's `agent-<id>.meta.json`, and a foreground call is taken for a hook agent of its kind whose meta is not read yet. Agents from before the Claude process started (a resumed conversation's) are left out, as its shells are. `id` is the hook's `agent_id`, `kind` its `agent_type` ("agent" when none). `started_ms` is the host's wall clock when SubagentStart reached the helper (native job `clock`, Unix milliseconds; absent until it answers), so a client shows the running time against its own clock without the state changing every second. Claude's agents also carry `name`, the `description` of `<transcript without .jsonl>/subagents/agent-<id>.meta.json` (trimmed, at most 200 characters; asked again on transcript changes until found, at most three times), and `tokens`, the input, output and cache-creation tokens of `agent-<id>.jsonl`'s assistant records, each `message.id` once (the most any of its records reported; cache reads are left out), absent until that file was read. The folder comes from the session's verified transcript path, never the hook's; an `agent_id` other than 1-128 ASCII letters, digits, `-` and `_` names no file. The helper watches each running agent's transcript and reads it on from where it stopped (a replaced or shortened file counts again from its start); a token change reaches watching chats with a timer at most once a second, a start, stop, name or clock at once. Codex agents carry `id` and `kind` only. Clients require these structured records; the former list of type strings is unsupported.
- `State.shells`: Running background shells, oldest first; they outlive the turn that started them. The field is left out while none runs, so a state without shells keeps the layout earlier recordings hold; clients read its absence as none. Claude's come from the session's transcript: a Bash result whose `toolUseResult.backgroundTaskId` is set (`run_in_background`, or a command Claude sent to the background when it outran its timeout) starts one, with the call's `description` as `name`, its `command`, and the call record's timestamp as `started_ms` (both absent when the call lies before the helper's first page); the `queue-operation` enqueue of a `<task-notification>` naming its `<task-id>` ends it (also its later notice, or a queued command carrying it). A successful `TaskStop` (earlier `KillShell`) naming it ends it too: Claude queues no notification for a shell it stops; a failed stop leaves it. The initial page keeps those queue lines without counting them against its bounds. A shell that started before the registry's `startedAt` belonged to an earlier Claude process (a resumed conversation) and is left out. Other harnesses report none.
- `Question.blocks`: Complete presentation, e.g. an approval operation as Block::Code with language json; c1654cc ChatSideConversation.swift:79-85.
- `Interaction.key`: Stable approval metadata identity when separate requests need distinct decision ids. Absent when id already identifies both the metadata and the decision.
- `Interaction.approval`: For approval interactions, normalized option0 allows and option1 denies. Additional choices and ordinary question indices keep their producer meanings.
- `Interaction.turn`: The turn and tool record this interaction belongs to (the ids of Record.turn and Record.id); None when the producer cannot tell. Old app: approval turnID and tool item.
- `Menu.default`: The native catalog's default choice, distinct from the current selection.
- `Queued.editing`: Editing holds this item until commit/cancel; native uploads must skip it.
- `Sample.boot`: Native boot identity; visible CPU fallback is retained only within this boot.
- `Sample.cpu_present`: Native counters were present, even when no interval delta exists.
- `Entry.target`: A symlink's target kind; None when dangling or not a symlink.
- `Entry.mark`: Reserved for git marks ("M", "A", "U", "D", "R", "!"); None until files.list honors `git`.
- `FolderSummary.bytes`: Regular-file sizes only.
- `Packed.skipped`: Sockets, fifos and devices left out, and files or folders this account cannot read (a folder counts once, its content unseen).
- `Install.installed`: Hooks/extension are currently installed; c1654cc ChatCoordinator.swift:218-220.
- `Install.optional`: Installation is optional and removable; c1654cc SettingsView.swift:417,429-431.
- `Install.reload`: Native command that applies an installation without restart; c1654cc SettingsView.swift:415.
- `Install.trust`: Native command to trust the installation after restart; c1654cc SettingsView.swift:414.

Enums and non-record encoders (generated from the actual codec):

```rust
tags!(FileKind {File => "file", Directory => "directory", Symlink => "symlink", Other => "other"});
```

```rust
tags!(Kind {Workspace => "workspace", Tab => "tab", Terminal => "terminal"});
```

```rust
tags!(Mode {Prompt => "prompt", Steer => "steer", FollowUp => "follow_up"});
```

```rust
tags!(Pause {Stopped => "stopped", Uncertain => "uncertain", DestinationChanged => "destination_changed", NeedsEdit => "needs_edit"});
```

```rust
tags!(RecordKind {TurnStarted => "turn_started", TurnEnded => "turn_ended", User => "user", Assistant => "assistant", Reasoning => "reasoning", Tool => "tool", Notice => "notice", Output => "output"});
```

```rust
tags!(DocumentKind {Add => "add", Delete => "delete", Update => "update"});
```

```rust
impl Encode for Binding {
    fn encode(&self, out: &mut Vec<u8>) {
        object(
            out,
            &[
                ("session", &self.session),
                ("transcript", &self.transcript),
                ("pid", &u64::from(self.process.pid)),
                ("start", &self.process.start.to_vec()),
                ("executable", &self.process.executable),
            ],
        );
    }
}
```

```rust
impl Encode for Node {
    fn encode(&self, out: &mut Vec<u8>) {
        let agent = self.agent.as_ref().map(|(_, binding)| binding.clone());
        object(
            out,
            &[
                ("id", &self.id),
                ("parent", &self.parent),
                ("key", &self.key),
                ("kind", &self.kind),
                ("name", &self.name),
                ("renamed", &self.renamed),
                ("cwd", &self.cwd),
                ("size", &self.size),
                ("agent", &agent),
                ("tty", &self.tty),
                ("detached", &self.detached),
            ],
        );
    }
}
```

```rust
impl Encode for Preview {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Text(text) => object(out, &[("kind", &"text"), ("text", text)]),
            Self::Attachment(kind) => object(out, &[("kind", &"attachment"), ("type", kind)]),
        }
    }
}
```

```rust
impl Encode for ReadSelection {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::All => object(out, &[("kind", &"all")]),
            Self::Lines { start, end } => {
                object(out, &[("kind", &"lines"), ("start", start), ("end", end)])
            }
            Self::First(count) | Self::Last(count) => object(
                out,
                &[
                    (
                        "kind",
                        &if matches!(self, Self::First(_)) {
                            "first"
                        } else {
                            "last"
                        },
                    ),
                    ("count", count),
                ],
            ),
        }
    }
}
```

```rust
impl Encode for Block {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Code { language, text } => object(
                out,
                &[("kind", &"code"), ("language", language), ("text", text)],
            ),
            Self::Markdown(text) => object(out, &[("kind", &"markdown"), ("text", text)]),
            Self::Attachment(path) => object(out, &[("kind", &"attachment"), ("path", path)]),
            Self::File(shown) => object(
                out,
                &[("kind", &if shown.image { "image" } else { "file" }), ("path", &shown.path), ("text", &shown.name)],
            ),
        }
    }
}
```

```rust
impl Encode for Split {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Leaf(id) => object(out, &[("terminal", id)]),
            Self::Branch { id, axis, children } => {
                let axis = match axis {
                    Axis::Rows => "rows",
                    Axis::Columns => "columns",
                };
                let children: Vec<_> = children
                    .iter()
                    .map(|(weight, split)| Child {
                        weight: *weight,
                        split,
                    })
                    .collect();
                object(out, &[("id", id), ("axis", &axis), ("children", &children)]);
            }
        }
    }
}
```

```rust
impl Encode for Child<'_> {
    fn encode(&self, out: &mut Vec<u8>) {
        object(out, &[("weight", &self.weight), ("split", self.split)]);
    }
}
```

```rust
impl Encode for Sent {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Native {
                written,
                may_have_sent,
                reason,
            } => object(
                out,
                &[
                    ("written", written),
                    ("may_have_sent", may_have_sent),
                    ("reason", reason),
                ],
            ),
            Self::Keys(_) => unreachable!("terminal keys must be delivered by the multiplexer"),
        }
    }
}
```

```rust
impl Encode for Edit {
    fn encode(&self, out: &mut Vec<u8>) {
        let before = self.before.as_ref().map(|v| base64(v));
        let after = self.after.as_ref().map(|v| base64(v));
        object(
            out,
            &[
                ("path", &self.path),
                ("before", &before),
                ("after", &after),
                ("backup", &self.backup),
            ],
        );
    }
}
```

## Compound results

These handlers combine API values or catalog/observation metadata. Their result annotations and encoders are the source for the operation rows above.

### Backend

```rust
struct Backend {
    mux: u64,
    key: String,
    label: String,
    default: bool,
                                                                                           
    external: bool,
}
```

### Launch

```rust
struct Launch {
    launch: u64,
    key: String,
    label: String,
                                                                                                
    program: Option<String>,
}
```

### Closed

```rust
struct Closed {
    closed: bool,
    confirmation: bool,
}
```

### Observed

```rust
struct Observed {
    binding: Binding,
    state: State,
}
```

### Chat

```rust
struct Chat {
    terminal: Id,
    binding: Binding,
    label: String,
    key: String,
    commands: Vec<String>,
    native_queue: bool,
    state: Option<State>,
    state_error: Option<Error>,
    page: Page,
    history_error: Option<Error>,
    pending: bool,
}
```

### ControlTarget

```rust
struct ControlTarget {
    pub key: String,
    pub id: Id,
}
```

```rust
impl Encode for Observed {
    fn encode(&self, out: &mut Vec<u8>) {
        crate::encode::object(out, &[("binding", &self.binding), ("state", &self.state)]);
    }
}
```

```rust
impl Encode for Archive {
    fn encode(&self, out: &mut Vec<u8>) {
        crate::encode::object(
            out,
            &[
                ("records", &self.page.records),
                ("earlier", &self.page.earlier),
                ("snapshot", &self.snapshot),
                ("state", &self.state),
            ],
        );
    }
}
```

```rust
impl Encode for Chat {
    fn encode(&self, out: &mut Vec<u8>) {
        let mut capabilities = Vec::new();
        if self.state.is_some() {
            capabilities.push("state");
        }
        if !self.pending && self.history_error.is_none() {
            capabilities.push("history");
        }
        if !self.commands.is_empty() {
            capabilities.push("commands");
        }
        crate::encode::object(
            out,
            &[
                ("terminal", &self.terminal),
                ("binding", &self.binding),
                ("session", &self.binding.session),
                ("label", &self.label),
                ("key", &self.key),
                ("commands", &self.commands),
                ("native_queue", &self.native_queue),
                ("state", &self.state),
                ("state_error", &self.state_error),
                ("records", &self.page.records),
                ("earlier", &self.page.earlier),
                ("history_error", &self.history_error),
                ("history_pending", &self.pending),
                ("capabilities", &capabilities),
            ],
        );
    }
}
```

### Hello

```rust
fn hello(&mut self, _p: Value<'_>) -> Result<(), Error> {

        if !self.helper.answerable() {
            if self.helper.identity.is_none() && self.helper.identity_job.is_none() {
                let job = self.io.submit(Job::Native {
                    name: "host.identity",
                    input: b"{}".to_vec(),
                });
                self.helper.identity_job = Some(job.map_err(|error| Error {
                    code: "io_failure",
                    message: error.to_string(),
                })?);
            }
            self.helper
                .hellos
                .push((self.fd, self.id, self.document.clone()));
            return Ok(());
        }
        let plugins: Vec<_> = self
            .helper
            .plugins
            .iter()
            .map(|p| p.borrow().name().to_owned())
            .collect();
        let mut out = Vec::new();
        let (uid, home) = crate::system::System::account().map_err(|error| Error {
            code: "io_failure",
            message: error.to_string(),
        })?;
        let home = home.to_string_lossy();
        let account = crate::json::Data::Object(vec![
            ("uid", crate::json::Data::Unsigned(uid.into())),
            ("home", crate::json::Data::String(&home)),
        ]);
        let (terminal, process) = self
            .helper
            .login
            .as_ref()
            .map(|login| {
                let login = login.borrow();
                (login.terminal, login.process.clone())
            })
            .unwrap_or_default();
        let process = process.as_ref().map(|process| {
            crate::json::Data::Object(vec![
                ("pid", crate::json::Data::Unsigned(process.pid.into())),
                (
                    "start",
                    crate::json::Data::Array(
                        process
                            .start
                            .iter()
                            .map(|value| crate::json::Data::Unsigned(*value))
                            .collect(),
                    ),
                ),
            ])
        });
        let identity = self
            .helper
            .identity
            .as_ref()
            .map(|json| crate::json::Data::Value(json.root()));
        crate::encode::object(
            &mut out,
            &[
                ("version", &wire::VERSION),
                ("frame_limit", &wire::LIMIT),
                ("chunk_kind", &(wire::Kind::Chunk as u64)),
                ("chunk_limit", &(wire::CHUNK as u64)),
                ("os", &std::env::consts::OS),
                ("arch", &std::env::consts::ARCH),
                ("account", &account),
                ("terminal", &terminal),
                ("process", &process),
                ("identity", &identity),
                ("plugins", &plugins),
                ("unavailable_harnesses", &self.helper.unavailable),
                (
                    "ops",
                    &OPERATIONS
                        .iter()
                        .filter(|method| self.helper.allowed(method) && self.registered(method))
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>(),
                ),
            ],
        );
        self.replies.borrow_mut().push_back((
            self.fd,
            wire::Kind::Response,
            self.id,
            [b"{\"result\":".as_slice(), &out, b"}"].concat(),
        ));
        Ok(())
}
```

## API identity

The following digest covers API types, dispatch/schema handlers, framing and encoding. It is maintained by hand until `helper/protocol.py` exists and was last generated before the files operations, so it no longer matches; the wire's own identity is the schema id (`HelperBinary.version`).

`sha256 380f47ab6192a22905ddf6c8d919b9ad305e07c5a00e60873c9dd8451b9d8344`
