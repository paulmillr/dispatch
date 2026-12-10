# dispatch-helper

Dispatch's helper on the new protocol, built from the helper's own crates (`helper/`:
core, harnesses, multiplexers, plugins) by path, unchanged; and the old-replay check, which proves on the recorded
corpus that every carried operation survives the move.

## What it is built from

- `core::DispatchHelper`, assembled as `helper/bin/src/main.rs` assembles it (`assemble.rs`): the harnesses (claude,
  pi, nanocodex, codex), the multiplexers (tmux, native, herdr), the typed programs' shell integration, the files and
  statistics plugins. Its private `dispatch` module and every handler stay as they are.
- `core::wire`: the helper's own old-wire codec, on the helper's side of its link.
- The UDP link in `udp.rs` and `udp/`: datagrams over `helper/protocol/ssp`, acknowledgment/loss, pacing and ordered envelope bytes. Parts carry their own states through `helper/protocol/state`.

## Use

- `dispatch-helper udp`: udp.open's server (host.rs `udp`): this helper's surface, the same parts as `local`'s, over
  our UDP protocol (`udp.rs`), detached, its socket on standard input (bound where ssh reached the host, on loopback
  when ssh came over loopback) and its key in the environment, so it outlives the ssh that asked for it. A private
  `~/.dispatch/udp.sock` returns the existing server's port and key on reconnect. Creators serialize through
  `udp.lock`; the child inherits the bound discovery listener and replies only after all its parts are ready.
  Each open allocates a fresh epoch; its authenticated arrival replaces the previous client's streams and adapters
  over the same backend. An established server survives a lost connection indefinitely. It ends on the viewer's
  bye, a signal, or within a minute if no viewer ever arrived. udp.close cancels only the latest unused offer.
- `dispatch-helper local`: the app's surface (`surface.rs`) over standard input and output: the link's envelopes
  (`messages::api`: call, cancel, result, notify, each with its route; the framing in `surface.rs`), a call on route 0
  to its part by its part id (`parts.rs`), one on a host's route to that host; results and notifications back. A part
  this helper does not serve is answered `Unsupported`. The C entry (`dispatch_helper_open/send/close`, declared in
  `swift/Sources/CDispatchHelper`) runs the same loop in the app's process, over a socket pair. It is also what
  `ssh.open` runs on a host (below), asking it for its heartbeat (`DISPATCH_HELPER_HEARTBEAT` in its environment, taken
  out of it so its shells do not inherit it, as udp.open's key is). Both ends of that channel then say how many bytes
  they received (`ssh.received` on route 0, never passed on) after each read that brought more than heartbeats, and at
  most a second later when files' acknowledgement waits; nothing but heartbeats since, nothing said (an idle link is
  quiet, as the app's own heartbeats are: DispatchLink `fresh`; nothing reads a heartbeat as a sign of life, a silent
  link is its transport's to time out; a heartbeat in flight is not in flight for the pace, since the other end
  may leave it unsaid); each paces by the other's (`surface::Paced`: udp/pace.rs: in flight the delivery rate times the
  round trip, and at most 10 ms of queue at the bottleneck), so a keystroke waits about a round trip there, not behind a
  buffer's worth of what went before it. Who is at the link's other end (`surface::Peer`: the app, a parent helper on
  ssh's channel, one over UDP) is on the parts' `Out`, for a part that sends differently by it.
  - **Send order** (spec "How protocol works?": "N queues ... nothing from lower priority queue can be send before
    previous is exhausted"), on every link, both ways: what waits to go waits in the helper by class (`surface::Class`,
    by part and command: keys = the pty's send/key/paste/mouse calls; commands = other calls, cancels and results;
    notifications = other notifications; state = the pty's and the mux's notifications; files = the files part's),
    the highest class first, each class in order, one set of queues for all terminals. What is written is past
    overtaking: a byte stream takes more only once what it was given went, a chunk (64 KiB) at a time; on ssh's channel
    between two helpers as much as the pace has room for; over UDP, below.
  - Parts registered (`parts.rs`, each from its own file under `src/parts/`):
    - `ssh` (8, `parts/ssh.rs`; spec "helper interfaces": `local` "has `ssh.open`"): ssh.open opens a host over ssh, on
      a thread of its own (`bootstrap.rs`: the payload's helper for the host's platform installed in the host's
      `~/.dispatch/bin/versions/<sha256>/` unless an identical copy is there), and runs `dispatch-helper local` there on
      ssh's channel (`relay.rs`): the app's calls and cancels on the host's route go to that host with their route
      rewritten to its own (0), its results and notifications come back on the route. Unless `pipe` is true it calls that
      `local`'s udp.open and sends to its port, with its key, at the host this side's ssh reached (OpenSSH: the HostName
      and Port its options resolve to, `ssh -G`; the in-process ssh: the address it dialed), never an address the host
      names: once datagrams went both ways the route moves to UDP and ssh's channel is let go; when none did in time (3 s
      at least after udp.open answered, and as long as getting there took) its server is closed (udp.close) and the
      route stays on the channel, `udp blocked`. Through a ProxyJump or ProxyCommand ssh names no address of the host's:
      UDP is not tried, `multi-hop` (spec: "multi-hop ssh ... gracefully degrade to ssh"). The result is the route and what host it is (its helper's ssh.host: identity and
      account, the old hello's fields), once that is settled and the host said. On the channel the route is paced by
      heartbeats both ways (above). Cancelling an opening stops it at once (what it started over ssh ends); an opening
      that makes no progress (no byte moved) for 60 s fails. ssh.close closes a host; a host that ends is `ssh.ended`
      (on route 0), and its calls in flight end `lost`. The ssh transports are the build's (`ssh::Open`): OpenSSH here;
      helper/ssh's build adds the in-process one.
      `ssh_route` and a pane's `ssh.opened` report the selected `transport` (`udp` or `ssh`) and why it is ssh when UDP
      was not refused by `pipe` (`reason`: `udp blocked`, `multi-hop`, or what udp.open said). The decision is published
      after negotiation, and a pane launcher's later decision updates the same route.
      `DISPATCH_TRANSPORT` (relay.rs `Mode`: read at each helper start, an in-process start included; a replay's peer,
      which no start reads it for, reads it on its first decision) picks the transport: `auto` (also unset), UDP with
      ssh's channel when it does not come up; `ssh`, never UDP (a pane's login keeps its ssh master); `udp` (test runs,
      the bed), UDP required: whatever leaves the host on ssh's channel returns an explicit error and never opens a
      channel route: UDP not coming up (its socket or key, udp.open's error, no reply, blocked, its stream breaking),
      no helper starting on the host (a failed bootstrap), this side not telling where ssh connects, and
      `pipe: true` / `--pipe`. Multi-hop stays on ssh's channel by design, and so does consent's choice of an ordinary
      session. A helper started with `DISPATCH_TRANSPORT` set passes it to every shell it creates (native/startup.rs
      INTEGRATION; a multiplexer's pane too, whatever its server was started with), so SSH launched from those panes has
      the same requirement. Started without it (auto), it passes nothing: a pane's login has whatever that pane's own
      environment holds (a tmux server started with `DISPATCH_TRANSPORT=udp` gives its panes udp).
    - ssh.host answers what host this helper runs on: its identity (core's host.identity: machine and boot ids,
      hostname, os, release) and account (uid, home), as the old helper's hello did; none of either it cannot tell.
    - What comes from a host on its route goes through the part it is for before the app gets it (`Part::heard`: a
      part's notifications, the results of its own calls there; as it came by default), in the order it came; a part may
      call on a host's route itself (`Out::call`, numbered from 2^63: the app's numbers stay below).
    - `udp` (9, `parts/udp.rs`): udp.open discovers or forks this helper's UDP server (`udp`, host.rs `udp`), listening where this
      host's ssh connection arrived (SSH_CONNECTION, as mosh-server does; every address without one;
      `DISPATCH_PROTOCOL_UDP_BIND`, mosh's --bind-server, overrides), and answers its port and key, never an address;
      with a fresh epoch once ready. udp.close ends one no viewer reached, only for the latest discovery offer.
      Cancelling an older offer never kills an active client. The requesting SSH link's end leaves it serving.
  - Records (a capture build with DISPATCH_CAPTURE set; captures README "Helper link recording"): every UDP stream
    records beside the configured capture, the server `udp-PID.rpl.zst`, a viewer `udp-PID-PORT.rpl.zst` (PORT: the
    server's): stream `datagrams` (each datagram as it went and came, with its peer) and stream `link` (the envelopes
    in them, as they came and as they were given to go). A UDP server's stderr goes to `udp-PORT.log` there (else
    nowhere: it has no terminal). The host's helpers record too: bootstrap exports DISPATCH_CAPTURE before the start
    (`$HOME/.cache/dispatch-capture/<6 bytes of the SHA-256 of this capture's folder, hex>/<its file name>`, as the
    app's bootstrap did), so a host's `local` and its UDP servers record from their first instruction; the tests
    collect that folder after each case (from another host: `ssh HOST tar -C .cache/dispatch-capture -c <folder>`).
  - **Over UDP** (`udp.rs`) the envelopes go in two lanes, so that what the spec lets go is let go and nothing else
    stalls behind it: calls, cancels and results in order, sent again until acked and copied under loss ("like input
    works in mosh"); notifications each alone in one datagram, never sent again ("notifications can be stale, we
    don't resent"; a part whose state must arrive sends it again itself). One too large for a datagram (compressed)
    is a part's bug: an error that ends the link, the route with it, never a silent drop. The ordered lane takes keys
    and commands as less than a datagram of it waits unsent (so a later keystroke still overtakes waiting commands);
    each datagram is filled the ordered lane first, then notifications the highest class first; small envelopes
    share a datagram. An ordered envelope's first datagram goes at once, the rest of a larger one (a large result, an
    upload) at the pace bulk data goes at (`udp/pace.rs`), so it does not queue at the path's bottleneck in front of
    what a person waits for. Chat's and git's state pieces (their root, chunks, hashes) wait for that pace too, after
    the screens and before files (`Lanes::pieces`), and the chat part makes a value's pieces only while the link has
    room for files (a later pass makes the value then current): a transcript opening on a slow link comes at the
    link's rate while typing is echoed about a round trip later. The cost is on fast paths: the pace's window starts
    from what this side last measured and grows a quarter a round (by `QUEUE`'s worth once it saw a queue, as a few
    pings seeing the other direction's queue during a download can make it), so a short large transfer no longer goes
    at line rate from its first round trip: 4 MB up at 20 Mbit/s and 50 ms took 1.75 s before and 1.75 to 2.6 s since,
    while a keystroke during it is echoed in about a round trip instead of about 300 ms.
  - Waiting for their part's registration, compiled but not on the link: the terminals (`panes.rs`, the pty part),
    the tree (tree.rs `Watched`, the mux part). Until then the app's old
    calls (files.list and reads, terminals.watch and viewer values, tree.watch) are not served.
- `dispatch-helper ssh [--ssh=CMD] [--server=PATH] [--pipe|--udp] [SSH OPTIONS] HOST`: the generated mux/pty commands over the host's `local` helper, drawing the terminal here. It opens a socket of its own (`~/.dispatch/run/PID/ssh.sock`), where the local whose pane it runs in finds it by its process and shares the host's route; it says its state there (`ssh.connecting`, `ssh.opened`, `ssh.ended`) and outlives that local in a multiplexer's pane. UDP falls back to SSH when unreachable.
- What the helper runs its own executable as: `native NAME` (isolated jobs), `launch KEY ARGS` (or run as `codex`,
  `pi`, `herdr`), `hook KEY [ENDPOINT]`, `renderer`.
- `replays REPLAYS --output DIR [--definitions FILE] [--class NAME] [--limit N] [--chat DIR]`: the old-replay check
  and the chat check (below).

## Design

Each registered part serves its own commands and sends its own notifications. The shared helper instance runs its original host integrations on a private socket. The app and hosts use the same envelopes (`surface.rs`); there is no combined terminal/mux carrier.

### Chats (`chat.rs`)

A `chat.open` call's records are partial: a record continues an item (a tool's call and its result are two records
under one id, a transcript is resent whole, a hook and a transcript give one message under two ids). `chat.rs` makes
items of them as the app does today (Dispatch/Chat: `ChatItem.matches` and `merging`, `Record.filled` and `display`,
`ChatSession.insert` and `mergeHistorical`, the coordinator's `apply` and `receiveHelper`), so that the native chat
(integration.md 1.12) carries items and the app needs no harness rule: turns of items, each item in the order of its
first record. Turn order is left to the app's dates. The freeze rule and the native outputs come with the chat
definitions.

### Read cache (`cache`)

`Cache::begin(app, spec)` returns a leased completed path or a `Writer` for a partial. Feed the writer the missing
1 MiB blocks, each with its SHA-256; `progress()` counts verified bytes once. Bad checksums request that block again;
a changed known checksum rejects a mixed source revision. `finish(writer, whole_hash)` checks the whole file,
renames `<identity>.download` and returns `Ticket { id, path }` with its lease already held. The source identity is
host/path/revision/length, encoded canonically and hashed for the filename. Remote paths never become cache names.

Resume records retain the source identity, block size and hashes. Restart rehashes existing blocks; only missing or
corrupt blocks need transfer. OS locks protect writers and every leased file across cache instances. Release each
ticket through `release(app, id)` after using it; `retire(app)` ends that app incarnation's leases and rejects its
subsequent begin/finish calls. Drop a cancelled `Writer` to release its lock. App incarnation ids must be fresh.
Copy a file out of the cache before sharing it outside the app.

Call `clean()` after reads/releases and periodically. It removes unlocked partials after 24 hours without a request
or new block write, then unleased final files in persistent LRU order, and, when the cache is still over its limit,
partials no writer holds, oldest first (a held partial stays; a limit of 0 changes nothing). Activity is explicitly synced in the transfer
record's modified timestamp; restart never resets it. A valid busy request also refreshes it; duplicate/corrupt blocks
that write no data do not. Clock rollback cannot rewind activity. `open_with` accepts an injected clock for tests.
The version1 record body and resume hashes remain unchanged; older records use their last persisted write time.
An abandoned data file created before its record uses its own last write. Writer/lease locks are checked first. Its byte count
includes protected entries, which may exceed the cap. Use an app-owned directory and an I/O worker: hashes stream
with one block of working memory; known block hashes occupy memory proportional to the retained transfer. Cache
hits also check the whole hash before returning a path. The transfer/route adapter supplies the blocks; it is not
part of this disk component. Tests use a stand-in block source derived from the recorded native topology fixture.

Not on the link now (the files part registers it back, `parts.rs`). Display reads (`files.read`) on the app's own
machine used it through the surface's old carrier (the cache in
`~/Library/Caches/dispatch-helper/reads` on Apple's systems, `~/.cache/dispatch-helper/reads` elsewhere, capped at
1 GiB): a read whose result fits one reply record (1 MiB) comes inline; a larger one is kept with `keep(app, bytes)`
(the bytes in hand, named by their content: the same bytes read again are the same entry) and its result names the
leased path, which the app reads itself and frees with `files.release`. The local helper's file is already on this
machine, but the copy is the snapshot the result's metadata describes, under a lease cleanup respects; the original
may change or go while the app shows it. Remote reads over a route are not wired yet.

### The bridge (`carried.rs`)

The definitions (`helper/protocol/messages/versions/<version>.json`) are the new protocol's own shapes. How the helper's old wire
writes some of them is the bridge's, as data (`BRIDGE`), each rule with a test on recorded data:

| rule | the old wire | as defined |
| --- | --- | --- |
| tuples (`processes`, `amount`) | an array of the fields | a message |
| bare (`node_id`) | the field alone | a one-field message |
| times (`*_ns`) | i128 as a decimal string | i64 |
| nones | left out in params, null in results; some fields the other way (written only when there is one, or only for a client naming a feature) | `T?` |
| inline (`chat_records.page`) | the page's fields in the records object | an optional message |
| unions | `{kind: <variant>, <fields>}`; `backend_list`, `chat_page` and `file_content` by their shape | a tagged, sized union |
| open enums (`error.code`) | any code | the enum, or 0 and the code's text in `other` |
| outputs | notifications by name (`chat.records`) | the method's outputs (`records`) |
| binary (`file_read_result`) | the file's bytes as a binary stream, then a frame with its metadata | one result: `metadata`, and the bytes as `content` |
| renamed (`terminals.scroll`) | `terminals.seek` (an absolute offset from the bottom); its own `terminals.scroll` is relative | the definitions' name |
| chats (methods on a `chat`) | the chat's pane and session (`terminal`, `session`) | the chat object (`chat`) |

Values are written in the layout of integration.md 6.2 (prefix varints, sized messages, flag-byte options, counted
lists, tagged sized unions, `value` as a tagged tree) and read back.

### SSH transports (`ssh`)

`Transport::exec(command)` returns a deferred, cancellable future of one owned connection and exec channel.
`Channel` has nonblocking input/output `File`s and a `Lease`. The lease exposes a pollable notification descriptor,
the complete exit/diagnostic snapshot, and async `close()`. Close is idempotent and waits for exec completion; an
OpenSSH process is reaped before completion is published. Dropping the lease requests the same cancellation.
Diagnostics retain the first 64 KiB separately from protocol stdout.
`Channel::finish()` sends input EOF and returns its reader and lease, keeping replies and status available without
cancellation. Drop any caller-created writer clones first.

`OpenSsh` takes the executable/options, destination and termination grace. OpenSSH keeps ownership of configuration,
authentication, host keys and jumps. Cancellation sends SIGTERM, resumes a stopped process, then kills it if the
grace expires. Exit 255 is reported as lost transport, since OpenSSH cannot distinguish it from a remote exit 255.

The optional in-process backend lives in the adjacent [`ssh` crate](../ssh/README.md). This crate has no third-party
dependencies, including optional or test dependencies. Backend crates depend on this transport interface and use
`Lease::new(stop,eof)` and its `Events` sink to share bounded diagnostics, notifications and one completion.

This is the transport boundary for the shared bootstrap; the CLI still uses the driver's bootstrap until that
migration lands. Without the `local` feature (the iPhone app's linked helper) there is no OpenSSH and no instance of
the helper's own crates (helper/'s crates are not compiled): each part keeps its parent role, rebuilding what hosts send
(parts.rs `all`), and answers route-0 calls Unsupported.

Tests send a captured binary recording through both directions, check input EOF, bounded binary diagnostics and
complete exit snapshots, and close one connection while another stays open. The adjacent crate reuses this contract
against both backends on a private loopback SSH server, and checks cancellation of pending trust/authentication.


## The old-replay check

This section records the original conversion corpus. The combined carrier and its `server --pipe`, `call`, `serve` and `unrecorded` tests have been retired; current surface tests exercise each registered part.

`replays` reads Dispatch's replay corpus (app journals and helper captures, `docs/replay.md`): every helper connection
an app journal recorded (`out.wire`, `in.read`) and every stdio, accepted, connected or spawned stream of a helper
capture whose bytes are the helper's wire. It decodes every request, response, notification, cancel and chunk with the
helper's codec, merges every part's shape (`shapes.txt`: each field, how often present, the kinds it held, number
ranges, strings when few), and with `--definitions` converts every carried part old wire -> definitions -> old wire
and compares exactly (objects as keyed sets).

On the corpus of 3695 recordings in 150 test classes (1,117,881 old-wire messages, both ends of each connection):

- **120,897 carried parts come back the same, 0 differ.** Every recorded field, enum value and error code converts.
- 996,984 messages are of calls the definitions do not carry, because the new protocol has them natively or no longer:
  `hello`, `echo`, `terminals.attach`, `terminals.input`, `terminals.resize`, `terminals.publish`,
  `terminals.control`, `terminals.observe`, and `backends.open`'s `topology`, `agent.changed`, `terminal.backend` and
  `clipboard` outputs (state of the tree and the panes, checked by `term` and `mux`); the helper's relative
  `terminals.scroll` (272); and old params the definitions replaced by decision (`BRIDGE.replaced`, named in
  `roundtrip.txt`): `chat.settings.set` (202: no fast), `queue.reorder` (2: the whole order), `queue.update` (2:
  command left out).
- The only stream that stops being the wire is a test's fake remote end answering its greeting with other bytes, on
  purpose (`SSHBootstrapFallbackIntegrationTests/testInvalidGreeting...`).
- Carried parts take 187.0 MB on the old wire and 174.4 MB as defined (-7%; -3% for the bulk: file contents, chat
  pages; -21% for the rest).
- Unchecked by the corpus (served, never recorded): `backends.create`, `backends.prefix`, `chat.tools`,
  `containers.create`, `layouts.zoom`, `queue.edit`, `queue.hold`, `queue.list`, `queue.restore`, `terminals.keys`,
  and the `chats` and `projects` values (their definitions read against the helper's code), and `clipboard.request`,
  `renderer.request`, `terminals.ready`, `terminals.history` (native or obsolete); the first group is checked live
  instead (test `unrecorded`, through the carrier), the requests of `Plan`s against given answers (test `serve`). No
  recording names a feature in `hello`.
- `latencies.txt`: per method, the time from a helper reading a request to writing its answer, as recorded.
- Per test class (`classes.txt`): recordings, methods, and whether its carried parts all come back the same. Every
  class also holds native traffic (at least `hello`): its recordings are made again at wiring, as integration.md 7.3
  plans; what this check proves is that the carried operations they exercise convert.
- `chat.txt`: every `chat.open` call through `chat.rs` (3,198 calls at each end): per harness, its live outputs' new
  items and changed ones. An earlier item than the last changed 0 times for claude, 11 for codex (a background
  command's tool item finished after its turn ended: 9; a reasoning copy's `time_ms`: 2) and 47 for pi (`completed` set
  after the next record began, within the turn); none changed once completed or after a later turn began: the freeze
  rule of integration.md 1.12. nanocodex has no chat in the corpus: its chats are unchecked until recorded.
- With `--chat DIR`, each call's events (`events/N.jsonl`), its items (`items.jsonl`) and where it was recorded
  (`index.jsonl`): run through the app's own item code on the same events, every call's turns and items are the same
  as `chat.rs` builds (all 6,396 calls of both ends, claude, codex and pi). Turns are compared by id, not by order.

## Tests

- `link`: calls through the in-process helper answer as the helper does (whole results: a chunked binary file read, a
  chunked listing, an unknown method).
- `replays`: both ends of a connection (the app's journal, the helper's capture: two recordings made independently)
  decode to the same messages in each direction; a stream that stops being the wire is reported where it stops.
- `carried`: every carried part of the fixture recordings comes back the same (and which parts the fixtures exercise,
  and which they hold that are not carried); an unknown error code comes back.
- `serve`: a viewer's calls through the request layer to the in-process helper: each record, read with the bridge, is
  what a second helper answers over its own wire.
- `local` (the binary as a process of its own): the native backend opened, a terminal created and typed into, its echo
  shown, a call that writes to the terminal made between two typed commands (the shell reads them in the typed
  order), a file read, over the protocol; stdin calls share one bootstrap, finish while stdin stays open, and keep
  going after a call error. Durations are checked as numbers, not as timing expectations.
- `chat`: every chat of the fixture recordings (claude, codex, pi) through `chat.rs`: its turns and items are what the
  app's own item code built from the same records (`fixtures/chat/oracle.jsonl`, captured from it). The fixtures
  exercise the merge's common paths; the corpus run above checks the rest.
- `replays::chat`: the fixtures' chats classed as `chat.txt` classes them, the same at both ends.
- `surface`: the envelopes through the surface: every call answered once, by its part or `Unsupported`; a call on a
  route nobody opened, params that do not read and a server or route that is not there answered as errors; a cancelled
  opening answered at once and the next call whole; bytes that do not read ending the link; a parent helper on ssh's
  channel hearing every byte received; each envelope in its class; a keystroke written after a long run of files on a
  slow output going before the files still waiting; between two helpers on a slow link (a clock and a bottleneck of the
  test's own), a keystroke after 2 MiB of files arriving about a round trip later. The old calls' tests (files.list and
  cached reads, terminals.watch with the app's viewer values over `fixtures/terminals/`, tree.watch) went with the old
  frames: the files, pty and mux parts bring them back when they register.
- `udp`: the UDP lanes datagram by datagram, some lost on purpose: a lost state notification delays neither a command
  nor another object's state and is never sent again; a lost command comes again, before the one after it; a bye ends
  the other side; a notification too large for a datagram is an error, not a silent drop; a keystroke pushed after a
  long run of files goes in the first datagram, before them.
- helper/ssh's `open`: ssh.open and udp.open over a real sshd (its README).
- Fixtures: `fixtures/replays/`, `fixtures/chat/replays/`, `fixtures/reads/` and `fixtures/terminals/` (copied from
  the corpus by `copy.py`, with each file's SHA-256 in `PROVENANCE.md`); `fixtures/chat/oracle.jsonl` (the app's
  items of those chats: Dispatch/Chat at commit 6624e1d1b0bbc5f31ec25a89a2f2530c983ae2e9, its item functions run as
  they are on the recorded records).
- Building on Linux: the helper's core runs `xcrun clang` and `xcrun ar` (its build script targets a macOS host); a
  shim `xcrun` that runs its arguments does. Run cargo outside `helper/` (its `.cargo/config.toml` points `TMPDIR`
  into the tree). Tests run with `HOME` (and `TMPDIR`) a scratch directory, and `SHELL` `/bin/sh`.
- A helper a test runner starts (`DISPATCH_TEST_ROOT` set: `.cargo/config.toml`, the process tests, the app's XCTest
  runner `test/xcode.py` and its in-app helper, the iPhone fixtures) never writes the account's own home: its home
  (`process::home`, and the `HOME` it keeps `~/.dispatch` under, `process::home_variable`) is its `HOME` when that is a
  scratch folder, else the root's `home` (as the app's `System.home`: the XCTest host runs with the account's `HOME`);
  an agent's settings folder from an environment that names the account's home is not taken; and every agent settings
  write is checked (`process::contained`): outside the root, that scratch `HOME`, `DISPATCH_FILE_TEST_ROOT` and
  `TMPDIR` it is refused with an error and logged ("a test's helper writes only in its test folders"). An XCTest run
  once wrote hooks naming `/tmp/dt-journal/.dispatch/bin/dispatch-helper` into the user's own `~/.codex/hooks.json`.
- On a Mac: a local pane's explicit command is one program (`exec -l <command>`, `Native::prepare`), so a test's shell
  script goes through `/bin/sh -c`; Darwin shows no environment of a platform binary (`/bin/sh`, `/bin/sleep`,
  `/usr/bin/ssh`) and kills a copy of one, so a test whose helper reads its agent's or launcher's environment runs a
  stand-in (`process::stand_in` in the lib tests, a program built with `/usr/bin/cc` in the process tests); its
  loopback delivers a datagram a moment after its send, so UDP tests wait for it. Tests that need what only Linux has
  (strace, `/proc`, namespaces) are ignored there with the reason in the test output.

## Limits

The link admits at most 16,384 unanswered calls and 8,192 typed state objects. A request past its bound is answered
`busy` before it runs or opens anything. Results release request slots after they leave the output queue; closing
an object releases its slot. Reopening an existing object does not take another slot. Cancels remain admitted so
a saturated client can release its work.

UDP discovery serves at most 64 pending socket connections, plus one bounded refusal reply. An overflow connection
gets a result on call 0 carrying `busy`, then closes without running a request. With more than 32 discovery connections,
unfinished requests and replies expire after 60 seconds without traffic, or 60 seconds plus their announced frame size
at 16 KiB/s since that frame began, whichever comes first. Trickling bytes cannot extend the total deadline. Below
that pressure these connections have no idle deadline. Every frame retains the link's 12,000,013-byte maximum.

Archive packs hold at most two transfers or 64 GiB per client and eight transfers or 128 GiB per helper. A pack reserves
its byte budget before starting; only one pack runs at a time. An idle archive expires after ten minutes. Cancelling,
dropping or departing releases its reservation after the physical worker has cleaned it up; another client cannot
drop that client's archive.

Sizes this helper makes and takes:

- Its terminals are at most 4,096 cells a side (`parts/pty.rs` `GRID`): a larger size asked (a client's resize, a tmux
  window of up to 10,000) makes a terminal of 4,096, so a tmux pane larger than that shows cut at 4,096. A host's
  state past it ends that host's route, and the viewer (`view.rs`) builds no terminal for one.
- A native terminal (3 nodes) is refused ("too many terminals are open here") unless 1,027 of the model's 65,535 node
  ids are free, so 1,024 stay free after it; what a tmux stream or herdr server describes is made only while 4,096
  stay free.
- A chat's tool output or diff is cut at 8 MiB where it is built, with a last line saying so.
- Nothing larger than the link carries (12,000,013 bytes) is sent. A result that large becomes a `too_large:` error. A
  notification that large becomes its object's `too_large:` error where its value has one (a git state, a chat
  listing, a chat's text), its value told as absent (chat records, the chat list, the model catalog) or an empty files
  listing marked `truncated`; only pushes no waiter waits on (a terminal's events, a piece of a state) are dropped,
  and logged.
- One item's failure is that item's, never the helper's loop: a watch or registry watch that cannot be made or set again,
  a worker that cannot start (transcript reader, discovery, UDP, a file job), a process table that cannot be read on
  a pass (the panes keep the last one), a hook endpoint that cannot be published or a connection it cannot accept, a
  git run the executor refuses, a Codex candidate whose process reads twice or not at all, a mosh view whose link or
  accept fails, an answer too large for its hook (over 1 MiB: that hook's `too_large` error), a Claude side
  conversation whose close fails, a thread the system refuses (the login shell's PATH search then gives only the known
  folders; a UDP server's waiter fails that `udp.open`): each is logged once a helper and retried on a later pass, or
  fails only its own call, view or chat.
- A stock mosh view that ends, however it ends (its peer gone, a receive or send error, a failed accept, its opening
  client closing), is closed as a reset of that view alone, over later passes: the helper's tmux clients, native
  terminals and hook endpoint are not touched. A close that fails or takes more than 5 s is abandoned; a new
  `mosh.open` is refused while a view is still ending.
- A host's terminal state is refused past 256 status records, an id over 128 bytes or of more than 8 parts (what
  `term` itself makes at most); a host's chat listing past 1,000 queued messages. A stored queue record with more
  than 50 items (the most a queue takes) is read as corrupt: that operation fails, nothing is deleted.
- The relay frees an app's object when its close (pty, mux, files, git or chat) is sent and forgets its link number
  once the close is answered; a host's notification for it after that is dropped.
  The chat queue's worker takes at most 256 jobs at once: past that an operation waits for a later pass, a job it
  refuses fails only that operation, and the lines of chats this helper no longer has go once idle.

- A call that writes to a terminal releases the pane's later keys at the helper's final record of the call: right
  after the keys on the typed path, but after the agent's own channel answered on the native path (nothing typed; on
  the corpus up to 1.9 s at p99 for `chat.send`, 1.6 s at most for `chat.command`). Step two knows when its own keys
  path typed.
- One viewer per UDP helper. Distinct app client identities get separate discovery owners and helper processes on
  the host. A newer authenticated epoch reconnects to the same helper; it replaces the old transport, whose older
  epochs are rejected. Separate helpers can use the same external tmux or herdr session. They do not share native
  PTYs or a helper-wide client admission table.
- The terminal side serves the helper's native terminals end to end; tmux and herdr backends go the same way (their
  topology, the helper's attach) but are not yet exercised in tests here.
- Layout geometry: the helper's layouts are weighted splits; they become mux's rectangles at a nominal window size.
- `history`, `scroll` and `seek` for herdr, the `hello`, `routes` and `link` values, the viewer values on a host's
  route (the host takes `size` and `view` only: no `identity`, no `focus` visits there), and the echo-off clock are not
  served yet.

## Configuration roots

`config::resolve` selects the existing hook installer's directory from explicit helper and verified agent environment
captures, an account-home fallback and the helper's filesystem working directory. It reads no ambient environment or
configuration files. Claude, Codex and Pi retain their own existing precedence, empty-value and path rules; Nanocodex's
hook installer has no root. Failed resolution is distinct from that known absence. Keep native path bytes in status keys,
preserve symlink/parent traversal, and use the same result for the audit/install and its launch/root status. The caller
owns process-generation verification and native publication; this resolver does not supply either.

## Helper-owned copies

`copy::Copy` coordinates one copy across source and target routes using typed asynchronous effects: target name probe,
pack, unpack open, verified transfer, commit and cleanup. `next` admits one command; `complete` retires it. The route
owner performs these effects on the existing files plugin and transfer workers. Neither the coordinator nor the app
forwards byte windows. The call owner supplies a fresh namespace and retains route incarnations until cleanup ends.

`copy::aliases` probes a dedicated private staging directory through its pinned descriptor. Exclusive entry creation
and actual file identities determine collisions on that filesystem; no case or normalization rule is guessed. Archive
rounds separate colliding selected names, then batch by source directory and existing policy. The files plugin retains
parent/replacement guards and decides conflicts with existing target entries.

Destination workers supply SHA-256-checked `Verified` receipts. Progress counts each block once and total grows as
archive lengths become known. One-block progress waits for the whole hash; every transfer must pass its whole hash
before unpack commits. Typed effects keep transfer bytes and temporary paths within the helpers. The native route
adapter and transport supply these effects; the standalone contracts use real files-plugin jobs and a block stand-in.

Cancellation sets the shared stop intent. Owners stop/drain their work before completing it, retain the original
commit result, and always drain cleanup. An admitted pack finishes before its awaited drop because its early drop
acknowledgement is not a cleanup fence. Cleanup verifies pack/staging removal, preserves stranded originals and reports
errors. `Failure` retains both the original and cleanup error plus known committed counts; uncertain effects are never
claimed undone. A late cancel cannot replace the last successful commit while cleanup finishes.

## UDP path and diagnostics

- `ssp::mtu::Mtu` performs DPLPMTUD (RFC 8899, RFC 9000 section 14): start at 1200 bytes, confirm with ping and padding, increase only on its ACK, try a size three times, then narrow the search. Probes wait at least 1 s or the measured RTO, whichever is longer; a completed search resumes after 600 s. A gain below 128 bytes is not worth another probe. The socket disables IP fragmentation. The ceiling is the maximum IPv4 UDP payload, 65507 bytes; local send failures and path loss bound the usable size. Three ordinary large-packet losses without a confirming large ACK reset to the base; an authenticated address change resets discovery too.
- Loss (`udp/flight.rs`): a datagram is lost once three later ones were acknowledged or one 9/8 of the round trip later was, or at a probe timeout: the path's own timeout (its RTO plus the ack delay, at least 20 ms, however long the path is), backing off by doubling to at most 1 s, or the path's own timeout where that is longer (an outage is probed every second; a path slower than a second is not given up before its acks can come). What is given up is kept, as long as an ack can still name it: one that does (a slow path, a reordering) delivers what the datagram carried, and its loss is taken back from the recent loss and the counts; the timeout's backoff stays until an ack of a datagram still awaited (Karn's rule). An ordered range acknowledged after it was put back to send is not sent again, and counts once.
- Acks (`udp/conn.rs`): an ack names its largest number and, as a set below it (`udp/set.rs`, encoded the smallest of three ways), the numbers received that the peer may not know of yet: one that went in an ack the peer has since acknowledged is not listed again (a number arriving after that ack is). A flow that goes one way acknowledges with datagrams that ask for nothing, so the peer never says it has them: a number is left out once eight acks listed it (the peer has it unless all eight were lost). Acks never ask for an ack themselves: a ping would also be a sample for the pace (`udp/pace.rs`), and one sent beside a download sees that download's queue and slows the next upload's start. The sender walks only what it has in flight within each run of the set. The encoding is unchanged: an older peer reads a shorter list, and a number it saw acknowledged it no longer holds a record of.
- Parts get the measured UDP RTO through their shared timing handle. RTT comes from timestamp echoes on normal traffic. Only when a measurement is due and no data goes does the link send a ping; a pending sample does not spin. Recent loss counts resolved ordinary ack-eliciting datagrams; MTU probes do not pollute it or the delivery rate. Files use bulk pacing and remain behind commands.
- `local.power { enabled }` on route 0 sets one shared background factor (2 or 1) and passes it to existing and newly opened hosts. Stats, git rereads, hidden pty updates, sender recovery, SSH heartbeats and UDP measurement/discovery periods consult it. An immediate user action retains its zero delay. The command is also available without local processes.
- `local.output { window }` on route 0 sets Slow connection mode for this helper and passes it to its hosts, only once it is on, then on every change. With it, a pty view whose newest state has waited untaken (a paced link's heartbeat; UDP's acknowledgement) for the link's round trip and 250 ms holds its pane until it is taken (`Native::hold`, per client): a native terminal is not read, a tmux pane is paused for its control client (`refresh-client -A '%N:pause'`) and captured again with its history when it continues; keys still go in. A herdr pane is left alone: herdr cannot pause a program for a client and already keeps only the newest frame for a slow one. Off, states only replace one another.
- `local.links { debug: true }` returns `LocalLinks`: one `LocalLink` per route. Without the explicit flag it returns Unsupported. No debug stream runs in the background. Values: measured RTT/RTO (ms), recent loss fraction, measured delivery (bytes/s), queue estimate and bytes, in-flight bytes, successful socket packet/byte totals each way, lost and lost_unreliable, working MTU and MTU probe count. Unknown values are optional. Bandwidth stays unknown: a quiet application's delivery rate does not establish path capacity. lost_unreliable counts lost notification datagrams the link never retransmits; it does not prove that a newer state replaced their contents.
- Logical state chunks remain stable. A larger working datagram batches multiple whole chunks; changing chunk size per path would change state hashes and cache offsets. A different logical chunk geometry belongs in the state's format and cache design.
