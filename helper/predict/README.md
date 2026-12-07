# dispatch-protocol-predict

Local echo ("prediction") for a terminal whose screen comes from a server, over Dispatch's own protocol or as a
mosh-compatible client: a typed key is drawn at once on a copy of the server's newest state, then confirmed by the
server's own screen or taken back. Pure: no I/O, no clock (the caller passes milliseconds), no threads, no dependency
but `helper/term`. Clean room: designed from what a user sees of stock mosh's prediction (helper/protocol/ssp/spec.md,
section 12) and from recordings of real programs; no mosh code, and no description of its algorithm, was used.

## Use

```rust
let mut predict = Predict::new(Config { profile: Profile::MOSH_SERVER, ..Config::default() });
predict.input(now, &typed);                       // bytes typed, as sent to the program (keys, pastes)
predict.sent(number);                             // ...they went out in the transport's unit `number`
predict.update(now, &state, ack);                 // the server's newest state, the newest number it had processed
let mut shown = state.clone();
predict.draw(&mut shown);                         // show `shown`; call `update` again at `predict.deadline()`
let stats = predict.stats();                      // guesses drawn, confirmed, taken back
predict.reset();                                 // foreground program changed: forget guesses and learning
```

- `Config`: `profile`, the layout rules (widths, clusters) of the terminal whose states are passed to `update`
  (`Profile::MOSH_SERVER` for a stock mosh server's screen, as helper/interop's client uses it; `MOSH` gives the same
  guesses: they differ only in the last column, where nothing is guessed; `GHOSTTY` for Dispatch's), `grace` (how long
  a guess the program has processed may wait to be drawn: 250 ms, and at least half the time keys take from typed to
  acknowledged, learned as they come), `underline` (draw guesses underlined).
- `ack`: for mosh, the echo acknowledgment (the newest client state the server processed at least 50 ms before the
  state was made: `ssp::mosh::Client::echo`; `number` is `Client::latest` after a send). For Dispatch's protocol
  use `update` for that transport. For Dispatch's protocol use `observe` and the pane's ordered input log below.
- `edit`, `decode`: the line editing model and the key decoder, public for tests and tools.

### Helper integration and foreground changes

`helper/bin`'s pty receiver owns one predictor per remote open. Its outgoing send/key/paste calls supply the
encoded terminal input; authoritative whole or recovered pty values supply snapshots. Drawing changes only a copy:
the recovery replica keeps the host's original state. Local echoes and subsequent host values use a monotone drawing
version. Peers without the optional `pty_prediction` evidence keep authoritative drawing.
Only the helper serving the app predicts; intermediate helpers forwarding panes keep their values authoritative.

The host pairs the screen with its open incarnation, exact cursor/row identities, foreground generation and latest
fully written input call ID. The native input queue keeps command boundaries across credit splits and credits only
successful completion. The receiver maps opaque call IDs to its own ordered predictor coordinates: rejected calls,
zero IDs and numerically decreasing IDs cannot shift later confirmations. Input payloads pass through unchanged.

Foreground identity comes from the existing captured native foreground query, through the typed core I/O API.
Changes to the foreground process group's pid, birth or executable change its generation. Output and completed
input trigger another query; an unknown program disables prediction. A changed generation calls `reset`, dropping
pending keys, prompt evidence, column limits and kind backoff, while retaining connection coordinates and lifetime
statistics. Another input incarnation starts a fresh predictor. History and password-input states disable prediction.

This live path uses `update`: external clients and harnesses can write outside its input queue, so its own completed
call checkpoint is not a complete all-source input log. Foreign attribution and learned columns from `observe` are
measured in explicit log replays below, not claimed for the live helper path. Program changes can only reset the
viewer once their foreground signal arrives.

### Left padding

Backspace and Left stop at the start of the proven input context, including when the field has a prompt or TUI
padding. The guard already handled the recorded bash and mc cases; no whitespace heuristic is added. This boundary
can protect more than the program's full editable field when typing started in the middle. Once a key cannot be
guessed, subsequent keys wait for acknowledgment, as elsewhere in the model.

`padding-bash` and `padding-mc` record narrow/wide typing, two runs of 24 Backspaces and a fresh command. With both
terminal profiles, every frozen drawn row and cursor matches a real later program state; five completed-log replay
delays (0, 20, 75, 250 and 1000 ms one way) have no visible rollback and settle exactly.

The same `logged_table` harness and all 25 recordings (125 cases) before and after the reset API/helper wiring:

| run | guesses | confirmed | drawn + confirmed | visible ordinary rollback | foreign drawn / hidden |
| --- | --- | --- | --- | --- | --- |
| before | 17,876 | 11,490 | 10,068 | 309 | 14 / 154 |
| after | 17,876 | 11,490 | 10,068 | 309 | 14 / 154 |

Every case's counters and latency fields are identical; all settle, no secret is drawn. Both totals also have 5,462
hidden ordinary rollbacks and 447 gone guesses. The two padding recordings add 297 confirmations and no visible
rollback. This table exercises the library's recorded input log, not the live foreground signal; separate helper
tests check local echo, native completion and reset on a changed generation. No replay improvement is attributed to
wiring: the existing lower boundary already passes these recordings.

### Dispatch's input log

One predictor per pane; `sent(end)` uses the exclusive offset through this viewer's input stream (including its
record framing). The host logs each completed write, in order, as the source incarnation and its own exclusive
stream end. The caller maps that identity to `Write::own` and supplies only writes through this complete frame's
log boundary:

```rust
predict.observe(now, &state, Input { start, written, writes: &writes });
```

- `start`: the first supplied log position (zero based); `start + writes.len()` is the frame's exclusive boundary.
  The suffix may overlap previously supplied entries; duplicates change no counters. Older boundaries are ignored.
- `written`: this viewer's exact own-written offset captured with that frame, even when earlier log entries have
  expired. Receiving or dequeuing input does not establish that it was written. Writes need not have been drawn by
  the application yet: the grace still applies.
- `Write { own, end }`: metadata only, never key bytes. A missing prefix is explicit (`start` beyond the previous
  boundary); a new source incarnation must not be confused with a restarted stream at offset zero.
  Start a new predictor when the pane or its own input-stream incarnation changes.
- A matching screen confirms only local keys the log says were written. Waiting local keys are never consumed by
  matching another viewer's text. Barrier guards use the screen paired with their write, so delayed earlier output
  cannot re-enable a remembered prompt across an invisible mode change.
- Outstanding guesses are taken back when another source wrote since their baseline or history is missing; the
  keys still unwritten are guessed again, hidden until the application echoes. These cases teach no kind backoff.
  `stats().attributed` / `hidden_attributed` count drawn / hidden guesses across foreign input; `unknown` /
  `hidden_unknown` count gaps. `undone` / `hidden` count the other rollbacks, and `gone` keeps its meaning.
- Attribution means another source wrote during the guess's lifetime; lengths alone cannot establish exclusive
  cause if the application also behaved unexpectedly. This conservative classification avoids teaching a false
  failure from shared typing. Keep using `observe` (the same frame/log at a deadline) once this mode is selected;
  switching back to the legacy acknowledgment API is an assertion failure.

The recorded tmux session, with completed-write log metadata replayed at 0, 20, 75, 250 and 1000 ms one way:
no ordinary visible rollback, no kind backoff. At 1000 ms, 6 drawn and 44 hidden guesses overlap the other viewer's
writes and are attributed. All recordings also settle exactly with a log and with every log prefix missing; no
secret key is drawn (checked after every local-input and frame event). These are replay results; live latency
with a host-published log is pending integration.

### Learned columns

With the completed-write log, a drawn guess that conflicts with the program's cells teaches the first column of its
failed edit. Later guesses on that row and unchanged prompt may draw cells only before that column, and move the
cursor up to it. The smallest failed column wins; wide edits use their full cell span. A rollback/reopened context
keeps the bound. A barrier key, resize, foreign input or log gap clears it; another row/prompt does not match it.
Hidden probes, late redraws that exhaust the grace, missing rows and other viewers never teach a column. Legacy
`update` keeps kind backoff alone: its acknowledgment cannot establish absence of another viewer's input.

A guess remembers its spatial rejection until confirmed or removed. Clearing the row guard at a barrier cannot
revive old hidden guesses; feedback from before that barrier cannot teach the new context's guard.

The bound gates drawing, as backoff does. Hidden guesses still confirm; passing the echo/backoff gate is remembered
independently of being drawn, so a new display constraint cannot change reconciliation or kind learning. Rejecting
guess construction instead loses useful confirmations. A limit cannot prevent guesses already drawn before the
first failure reaches the viewer.

`logged_table` replays 23 real recordings at 0, 20, 75, 250 and 1000 ms each way, with a stand-in completed-write log,
before and after limits: 17,504 guesses in each, 11,193 confirmed in each, visible ordinary rollbacks **439 → 309**,
hidden ordinary rollbacks 5,258 → 5,388, gone 446 in each; foreign drawn/hidden 14/154 in each. Every case settles,
no secret is drawn, no case loses a confirmation or gains a visible ordinary rollback. Counts are guesses, including
reconciled guesses: one key can be guessed more than once.

There is a latency tradeoff: drawn-then-confirmed guesses fall from 10,004 to 9,788, mainly in random canonical-mode
input. Those 216 confirmations arrive hidden. On `fuzz-cat` at 75 ms one way the median rises from 0 to 134 ms;
on shared mc at 250 ms, 0 to 43 ms. Bash, mc alone, the agents alone and shared bash have identical outcomes before
and after. Shared mc (one half of a split tmux window, repeated edge edits, two real clients):

| one way, ms | visible ordinary rollbacks, before / after | confirmed, both | after latency median / p95, ms |
| --- | --- | --- | --- |
| 0 | 3 / 2 | 160 | 0 / 0 |
| 20 | 5 / 3 | 154 | 0 / 40 |
| 75 | 11 / 6 | 148 | 0 / 150 |
| 250 | 34 / 17 | 135 | 43 / 501 |
| 1000 | 101 / 66 | 123 | 1051 / 2000 |

Replay at 75 ms one way (latency: a key until the screen holds its recorded visible prefix once more; missing means
that prefix never became visible). The agent recordings retain key/output order with assumed timing (PROVENANCE),
so these are replay latencies, not live agent redraw measurements:

| recording | confirmed | drawn + confirmed | visible ordinary rollback | foreign drawn / hidden | median / p95, ms | missing / visible keys |
| --- | --- | --- | --- | --- | --- | --- |
| bash | 64 | 56 | 0 | 0 / 0 | 0 / 149 | 0 / 47 |
| mc | 219 | 216 | 0 | 0 / 0 | 0 / 150 | 0 / 174 |
| codex | 54 | 48 | 0 | 0 / 0 | 0 / 154 | 0 / 55 |
| claude | 75 | 71 | 0 | 0 / 0 | 0 / 151 | 0 / 64 |
| pi | 52 | 44 | 0 | 0 / 0 | 0 / 151 | 0 / 48 |
| bash, two clients | 42 | 38 | 0 | 0 / 8 | 29 / 151 | 2 / 41 |
| mc, two clients | 148 | 140 | 6 | 0 / 7 | 0 / 150 | 3 / 132 |

Shared codex/claude/pi recordings and a live comparison with a host-published log have not been measured.

## Model

- **An overlay, never a change to the server's state.** A guess is a span of cells on one row (the row's identity, the
  cells before and after, the cursor before and after), made when the key is typed, on the row as the server last
  showed it plus the guesses before it. `draw` copies each drawn guess's cells onto the current row: everything else
  shown is the server's, so nothing stale can stay. Taking a guess back is dropping it: exact, O(1). A guess's cells are
  absolute, not an operation replayed on every state: the echo often arrives before its acknowledgment (measured on
  stock sessions: bash echoes 8 ms, codex 30 ms after receiving a key, the ack arrives 59 ms after it), and absolute
  cells drawn over a state that already has them change nothing (a replayed insert would show twice).
- **What a key does** (`edit`): written by the term crate's own terminal on a one-row copy of the line, so widths, wide
  characters and clusters are the server terminal's (`Config::profile`: the same table as the terminal whose states
  are passed to `update`, or a guess and its echo disagree on a width). Text overwrites blank cells or is inserted, the
  text right of it moving into the first gap of 4 blank cells (a box's or a pane's padding stays: a border does not
  move); Backspace and Delete close the text up to its gap; Left and Right move by a character (Right only over text).
  A wide character takes two columns (the second blank) and moves the cursor by two, an insert moves the rest by its
  width, and Backspace, Delete, Left and Right go by the width of the character they cross. Nothing is guessed that
  reaches the last column (programs and terminals wrap their own ways, a wide character more so), for text of no width
  (a combining mark typed alone changes the character before it), left of where typing began on the row (a prompt is
  not the user's text), or for other keys (Enter, Tab, Escape, control keys, Up, Down...: barriers). Text typed onto faint cells (a
  hint: codex's placeholder, a suggestion) replaces the hint. A fast path writes printable ASCII onto blank cells
  directly (checked equal to the terminal's result on every guess, in tests and benchmarks).
- **Judging** (each `update`): a guess is confirmed when the state shows its cells (text and width; an erased cell
  equals a space; colors are the program's), and every guess before it with it. A guess changing no cell (a cursor
  move, a space at the end) is judged by the cursor, and only as the first guess left (the cursor passes a column more
  than once). Nothing is taken back before the server says it processed the key (a state may catch a program midway).
  After that, the first guess left is taken back when its cells show something else, or after the grace when they still
  show what was there before (a program drawing late gets that long: 250 ms, and at least half a round trip, as a mosh
  server sends states up to half a round trip apart and a late echo comes with a later state); every later guess goes
  with it. A guess whose line is gone (the text left of where typing began is not there: scrolled away, drawn over by a
  full-screen program; or emptied after a later barrier key, an agent clearing its input box on Enter) is dropped
  without counting against its kind. States are told apart by content only: a mosh client applies each
  diff to the base the server names, so different states can carry the same version.
- **Drawing only where the program echoes (the password rule, below).** Guesses are drawn only in a context that
  echoes. A context is a row since the last barrier key; it echoes once the program drew a guessed visible character
  exactly where it was guessed, replacing something else.
- **Keys not guessed wait**, with every key after them, until the server has processed every guessed key before them
  (the state then holds all of those). Then, if only text is left on the way, the state is read for how much of it it already shows around the cursor (the keys played on an empty
  line; the most that the text left and right of the cursor agree with), and the rest is guessed in a new context.
  A guess taken back sends its key and every later one back to wait the same way: they are guessed again on what the
  program really did (the way a game reconciles its client with the server).
- **Backoff**: each kind of guess (text at the end, text inserted, a deletion, a move) learns on its own: after one was
  drawn and taken back, that kind needs twice as many confirmations (drawn or not) as before, at most 64, before it is
  drawn again. An app that does one kind its own way keeps the others.
- **Moves and switches**: a line drawn again on another row (codex draws its input box lower as what is above it
  grows) is followed: where a guess's row no longer holds the guessed line but the cursor's row does, guesses and
  context move to it. A guess is judged in the buffer it was made in (a program switching to the alternate screen leaves
  it where it was). Another size drops every guess (rows rewrap).

## The password rule

A typed character is drawn before the server shows it only when, since the last barrier key and on the same row, the
program has drawn one of the keys typed there, a visible character, exactly where it was guessed, replacing something
else. A prompt that does not echo never draws what is typed into it, so nothing typed into it is ever drawn.

- A context ends, and what it has not drawn yet stays hidden, at: a barrier key (Enter, Tab, Escape, control keys...),
  a guess taken back, another screen size, the cursor leaving its row or landing where no guess put it, the row's text
  changing left of where typing began.
- One relaxation, for a new line only: a context starts echoing at once when the same buffer, column and text left of
  the cursor (a visible character in it) is a prompt that echoed before, nothing but a hint is right of the cursor, the
  line is not the row a barrier key was typed on while the screen is as it was then (tmux's prefix, Escape: invisible
  mode changes), and the keys are not ones guessed again after a guess was taken back (`q` that quit a pager is not
  typed into the shell). Password prompts have
  their own text ("Password: ", "[sudo] password for user: "): they never match a shell's prompt. A prompt is forgotten
  when a guess drawn under it is taken back.
- Measured: every key typed into `read -s`, Python's getpass, `openssl passwd` (twice) and whiptail's password box,
  over every link of the tests (local; 20, 75, 250, 1000 ms each way; 40 ms with 15% of states lost and 60 ms of
  jitter, three seeds): none drawn (`every_session_settles_and_draws_no_secret` checks every draw).
- What the rule cannot cover: a program that stops echoing without a key the client sees as a barrier and without
  moving the cursor or changing the line left of the typing (no program observed doing that), and the keys typed
  within one round trip before such a switch reaches the client (no client can know earlier).
- What it costs: the first key typed on a line under a prompt never seen echoing waits for the program's echo (one
  round trip); on lines with nothing left of the cursor (an editor's new line, `cat`) every new line does.

## Agents (codex, claude, pi)

Stock mosh leaves prediction off for programs that draw a typed character later than about 50 ms after receiving it
(helper/protocol/spec.md, Phase 3), which agents do. Here a guess the program has processed but not drawn yet waits its grace
(250 ms, at least half a round trip) before it is taken back, and drawn guesses are judged by their cells, not by when
they come, so agents keep prediction.

- On the stock session recorded in the bed with codex on a clean link (`compare`): stock showed typed characters after
  31 ms (median), this crate after 0 ms, nothing taken back.
- On the term crate's recordings of codex, claude and pi (keys and output in order; timing assumed: keys 60 ms apart,
  output right after): every link up to 250 ms each way shows the median typed character at once (codex and claude
  0 ms, pi 0-15 ms), and nothing drawn is taken back. codex draws its input box on another row as what is above it
  grows: guesses follow the line.
- In the bed (below): at 3g-like (150 ms round trip) codex 218 -> 5 ms and pi 199 -> 5 ms (median); at 500 ms round
  trip claude 49 -> 6, pi 660 -> 5, codex 665 -> 405; at 2 s claude 2088 -> 5. claude's whole typing step shows at
  once on every profile (p95 at most 9 ms but at 2 s). codex keeps a part of the round trip over a stock mosh server:
  its placeholder reaches the client without the faint attribute, so the first key, typed before the placeholder, is
  guessed as an insert, taken back unseen, and the line echoes from the second key on.

## Multiplexers and other clients

- tmux (fixtures/tmux.session): two panes, typing in each and switching between them, and a second client typing into
  the same line. The pane switch ends the context (the cursor leaves its row); the other client's text conflicts with
  guesses on the line, which are taken back when the server says it processed the keys, and guessed again on the line as
  it is. Nothing drawn was taken back up to 250 ms each way; at 1000 ms, with both typing into the same line within one
  round trip, 25 drawn characters were taken back (each shown for about a round trip).
- A client never guesses another client's keys: it sees them only as the program's output. Dispatch's protocol keeps
  one `Predict` per pane, fed with the keys sent to that pane.

## Validation

`cargo test` (stable Rust; about 2 minutes on two cores, built with `opt-level = 2`):

- `fixtures/*.session`: real programs run in a pty with timing (`fixtures/sessions.py`, `fixtures/record/`): bash,
  dash, zsh, fish, Python's REPL, vim, nano, whiptail, tmux with a second client, wide characters in bash (typed,
  inserted, crossed by every editing key, a combining mark, lines past the right edge), and random keys (text, wide
  characters, Backspace, Delete, cursor keys, Home, End, Enter) into six line editors that execute nothing;
  `app-*.session` the term crate's agent recordings (`fixtures/apps.py`). Provenance: `fixtures/PROVENANCE.md`.
- `edit.test.rs`: every key typed into those programs guessed on the row before it, against the row and cursor the
  program showed after it (a table: every line editor's echo is guessed; what differs is listed and explained), the
  fast path equal to the terminal's result on every guess, with Dispatch's widths and a stock mosh server's; and edits
  around wide characters, with both (`wide_characters_take_their_width`).
- `sim.rs`: a session as a client of a mosh-like link sees it (keys reach the program `delay` later, states after
  output and when the echo acknowledgment moves, arriving `delay` later; states lost, late, out of order; the person
  types the next part once the client's screen shows what the recording waited for). Over every session and link:
  - the screen ends exactly as the server's, nothing left guessed;
  - nothing typed into a prompt that does not echo is drawn;
  - programs typed into as a person does draw what was guessed (nothing drawn is taken back), agents included; known
    exceptions: fish's autosuggestions (3 drawn guesses at 0-20 ms before inserts back off), two clients typing into
    one line at 1000 ms;
  - up to 250 ms each way most typed characters show before a round trip;
  - every session plays the same with every state at one version (states are told apart by content).
- `a_frozen_server_shows_only_what_it_then_draws`: the server frozen (SIGSTOP) while a line is typed: on every line of
  every session, the keys after its first two reach the server only at the line's end, with no state or
  acknowledgment meanwhile. Every screen drawn during the freeze is the frozen state but for the cursor's line, and
  that line and the cursor are what the server shows then or after some of the keys; when it catches up the screen is
  its own. With both profiles (the predictor given the server terminal's): in `wide`, 59 of the 66 wide characters
  typed frozen (Dispatch's widths) are drawn before the server has them (the rest reach the right edge or come after
  it), every Backspace, Delete, Left and Right across them too, the combining mark is not guessed (the keys after it
  wait for the server); no screen shows anything the server does not draw. The exceptions are the known ones (fish's
  autosuggestions, the second tmux client, zsh without a configuration, a tty's own echo): without a state nothing is
  judged, so such a guess stays until the server catches up. The predictor given the other profile than the server
  (`mixed`) draws the emoji the tables disagree on one column short.
- `any_input_in_any_order_settles`: random bytes typed (text, wide characters, controls, escapes, pastes, bytes that
  are not UTF-8), acknowledgments going back, numbers out of order, sizes changing, over the recorded programs' states:
  no panic, every drawn screen the state's shape, everything settled once acknowledged (24 seeds; `FUZZ_SEEDS=3000`
  passes too).
- `input.test.rs`: keys as the term crate encodes them in every cursor key mode, pastes with and without brackets.
- `compare/` (separate package: interop's capture reader, ssp, term, this crate): a recorded client session (stock
  mosh's or ours, from the bed's records: `compare/bed.py`) against this crate on the same keys and server states.
  A screen no state had is counted as typed ahead when every row but the cursor's is the newest state's and the
  cursor's row, left of the cursor, is what a later state shows there (local echo of what the server shows next); the
  rest are unconfirmed (replayed: wrong, or typed ahead on a line that left before a state showed it) or unexplained
  (recorded). A server that gets several keys at once (a slow link, a server stopped and resumed) never has the lines
  between, so screens typed ahead equal no state.

## In the bed

helper/bed, our client (`ssp-client`: helper/interop's client with this crate, against a stock mosh-server) against
stock mosh 1.4.0, 2 runs per cell, the bed's typing rows: ms from a key until the client's screen holds the text typed
so far, median (p95), stock / ours. Confirmation run (build of 17:12; lossy-wifi and bad-cell with the bed's time-based
fades):

| profile          | shell                   | codex                     | claude               | pi                        | shared, second client     | codex in tmux         | codex in herdr        |
| ---------------- | ----------------------- | ------------------------- | -------------------- | ------------------------- | ------------------------- | --------------------- | --------------------- |
| clean            | 10 (159) / 5 (155)      | 37 (42) / 5 (36)          | 21 (32) / 5 (7)      | 16 (16) / 5 (16)          | 11 (162) / 5 (156)        |                       |                       |
| 4g-like          | 5 (158) / 5 (156)       | 5 (73) / 5 (73)           | 5 (91) / 5 (6)       | 5 (72) / 5 (58)           | 5 (156) / 5 (156)         |                       |                       |
| 3g-like          | 5 (161) / 5 (162)       | 218 (249) / 5 (187)       | 5 (194) / 5 (5)      | 199 (230) / 5 (165)       | 198 (349) / 5 (156)       | 214 (245) / 5 (242)   | 223 (256) / 6 (187)   |
| high-latency     | 5 (614) / 5 (514)       | 665 (793) / 405 (761)     | 49 (635) / 6 (498)   | 660 (773) / 5 (567)       | 662 (941) / 152 (451)     | 658 (763) / 419 (692) | 669 (793) / 436 (694) |
| devtools-slow-3g | 738 (2090) / 740 (2088) | 2187 (2332) / 1776 (2267) | 2088 (2319) / 5 (84) | 1590 (2113) / 1412 (2084) | 2123 (2255) / 1424 (1950) |                       |                       |
| packet-loss      | 5 (156) / 5 (151)       | 5 (94) / 5 (103)          | 5 (79) / 5 (8)       | 5 (58) / 5 (57)           | 5 (154) / 5 (157)         |                       |                       |
| unstable         | 5 (153) / 5 (155)       | 108 (216) / 6 (165)       | 5 (370) / 5 (9)      | 146 (324) / 6 (168)       | 5 (265) / 5 (157)         |                       |                       |
| lossy-wifi       | 37 (197) / 5 (157)      | 57 (68) / 5 (58)          | 53 (69) / 5 (6)      | 44 (53) / 5 (32)          | 44 (220) / 5 (239)        |                       |                       |
| bad-cell         | 5 (172) / 5 (170)       | 235 (385) / 5 (214)       | 5 (210) / 5 (6)      | 204 (733) / 5 (135)       | 5 (230) / 5 (219)         |                       |                       |

- The typing step is each session's first typing: until the program echoes one key on that line the keys wait for
  the round trip (the password rule), where stock draws at once: that is the p95, and at devtools-slow-3g (2 s round
  trip, most of the 19 keys typed before the first echo arrives) the shell's median too, equal to stock's.
- codex over a stock server keeps a part of the round trip (405 ms median at high latency, against 665): its
  placeholder reaches the client without the faint attribute, so the first key, typed before the placeholder, is
  guessed as an insert, taken back unseen, and the line echoes from the second key on. Replayed through the current
  crate the same records give 296 to 341 ms; run to run the median moves with the key the first echo lands on.
- An earlier run (build of 16:28) was worse under `unstable` (codex 86 ms, the second client of `shared` 130 ms):
  that build guessed on a stale row whenever two states shared a version (a mosh client applies each diff to the
  base the server names, so states made from different bases can). Fixed, with a test; the table above is after it.
- Between 17:19:30 and 17:25 UTC another load ran on the server-side cores of two of the run's five core pairs: 84
  cells overlapped that window; none differs from its twin run beyond the usual spread, so all were kept.
- Mispredictions: every recorded session of both runs (both transports' records, the multiplexer cells, each
  participant of `shared` on its own) replayed through the current crate, the same keys and server states the clients
  got (`compare/`; on cells where the code is the same it reproduces the live client's latencies within 1 ms): no
  guess drawn then taken back, out of 2,226 drawn (confirmation run) and 2,001 (first run). The 4 counted as taken back
  before were the second client of `shared` under `unstable`: the bed's `resize-b` step resizes its window and types
  in the same step, and the new size dropped its drawn guesses (rows rewrap); a new size now counts them as gone. 72
  and 70 guesses were dropped because their line was gone before a state showed them: scrolled away (`yes`), drawn
  over (a stock server has no alternate screen, so `less` draws over the shell), emptied by the Enter that followed, or
  rewrapped by a new size. Of the replayed screens no state had, 497 were typed ahead (confirmed by a later state) and
  77 unconfirmed, each a line typed ahead that left before any state showed it: the shell's `yes $((1+1))-flood-0`
  scrolled away by its own output in the state that first had it (67), claude's and pi's input box cleared by the Enter
  that came with the last keys (9), the second `shared` client's line rewrapped by its new size (1).
  Stock's own screens cannot be counted the same way: it underlines its guesses while the link is slow, so its
  predicted screens never equal a state (interop's `explain` calls them unexplained); and in these runs our client drew
  the session two rows lower than the screen it models (fixed since in helper/interop), so its recorded screens could
  not be compared either: hence the replay.
- Wide characters with the server stopped (target `wide`: `echo ab日本cd語e🙂f-0` typed, then a line of CJK, ASCII
  and an emoji typed while the server side is stopped for 3 s after its second key; 5 profiles, 3 runs each): ours
  shows the median key at once everywhere (0 ms; the p95, 146 to 365 ms, is the typed spaces: a trailing space shows
  only with the next character); stock 10 to 761 ms, and 2.5 to 3.5 s for the keys typed while stopped. No screen of
  ours, recorded or replayed, shows anything but the newest state and the typed line ahead of it (12 to 19 such
  screens a run: one per key the stopped server gets at once), the wide characters at their columns; nothing drawn
  was taken back.
- A link down for 45 s (interop's recorded stock session `blackout-45s-shell`, replayed): keys typed meanwhile show at
  once with this crate (median 0 ms, at most 153 ms) and once the link is back with stock mosh (p95 46.6 s); nothing
  drawn was taken back.
- `shared` (two clients on one tmux session): each client's predictor only gets its own keys, so the other client's
  keys are never drawn as guesses; the second client's own guesses survive the first's output landing on its screen.

## Benchmarks

`cargo +1.98.1 bench --offline`, one pinned core; all 23 recordings over a link of 75 ms each way using the legacy
acknowledgment path (these timings do not measure `observe`). Nine runs, medians; every run's counts equal the first
run's; the fast path checked equal to the terminal's result on every key:

| call                                                | per call       | calls in a run |
| --------------------------------------------------- | -------------- | -------------- |
| `input` (a key: decode, guess)                      | 1.61 us        | 3,174          |
| `update` (a state: judge, context, resume)          | 2.47 us        | 4,720          |
| `draw`                                              | 0.18 us        | 7,811          |
| `edit`, typing where the text ends (fast path)      | 0.21 us        | 1,594          |
| `plain`, the same keys (through a one-row terminal) | 4.50 us        | 1,594          |
| `edit` / `plain`, every other key                   | 3.16 / 3.17 us | 1,366          |

- No SIMD: nothing here scans more than one row (at most a few hundred cells per call); the time goes to the
  one-row terminal (restore, parse, snapshot) that writes the cells for keys off the fast path.

## Limits

- fish's autosuggestions (gray text right of the cursor that typed text replaces) are guessed as text typed text goes
  before; a few such guesses are drawn and taken back before inserts back off.
- Canonical-mode programs (`cat`, `read` without readline, Python's `input()` without readline): the tty echoes cursor
  keys and Delete as `^[[D`, erases a wide character one column: such guesses are taken back, their kinds back off.
- A stock mosh server has no alternate screen: a command that starts a full-screen program (`... | less`) may never
  show its echo in a state the client gets; its guesses are dropped as gone (nothing wrong was shown, nothing learned).
- Keys typed while a barrier is on its way are guessed once it is processed, but only if what follows it is text;
  Backspace or cursor keys on the way keep them waiting.
- Programs that draw typed text later than the echo acknowledgment (fish 4, agents under load): guesses resumed after
  a barrier may be placed on a line not yet drawn; they are hidden and taken back, so such typing shows later, never
  wrong.
- Insert or overwrite is not learned per program: insert is guessed, and the gap rule decides how far text moves.
- A hint is recognized by the faint attribute only; a stock mosh server does not pass it on (codex's placeholder),
  and hints in a color (fish, zsh-autosuggestions) look like text.
- No guess spans rows (wrapping lines, multi-line input boxes growing).

## Files

- `src/lib.rs` public records; `src/input.rs` keys to actions and ordered-write bookkeeping; `src/edit.rs` what an
  action does to a row (and row geometry); `src/predict.rs` the overlay engine; `src/session.rs`, `src/sim.rs`
  (tests) the recordings and simulated link.
- `benches/bench.rs` the benchmark.
- `fixtures/sessions.py` and `fixtures/record/` record the sessions; `fixtures/apps.py` derives the agents' sessions.
- `compare/` stock mosh against this crate on bed records.
