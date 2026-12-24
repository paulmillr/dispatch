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

- `Config::profile`: the layout rules of the terminal whose states are passed to `update` (`GHOSTTY` for Dispatch's
  helper, `MOSH_SERVER` for a stock mosh server's screen). With another table a guess and its echo disagree on a
  width.
- `Config::grace`: how long a guess the program has processed may wait to be drawn by it: 250 ms, and at least half
  the time keys take to be acknowledged.
- `ack`: for Dispatch's helper, the viewer's newest input the host wrote to the program. For mosh, the echo
  acknowledgment (`ssp::mosh::Client::echo`; `number` is `Client::latest` after a send).
- One predictor per pane and viewer. A client never guesses another client's keys: it sees them only as output.

### Helper integration and foreground changes

`helper/bin`'s pty receiver owns one predictor per remote open (`parts/pty/prediction.rs`). Drawing changes only a
copy: the recovery replica keeps the host's state. Only the helper serving the app predicts; one that forwards panes
keeps their values authoritative. A peer without the `pty_prediction` evidence is not predicted.

- The host pairs the screen with its open incarnation, exact cursor and row identities, the foreground generation and
  the newest input call it wrote in full. The receiver maps call ids to its own order, so rejected or decreasing ids
  cannot shift later confirmations. Input payloads pass through unchanged.
- A change of the foreground process group's pid, birth or executable is a new generation: `reset` drops pending keys,
  prompt evidence, column limits and backoff. An unknown program, history and a password-input state turn prediction
  off. Another input incarnation starts a new predictor.
- This path uses `update`, not `observe` (below): external clients and harnesses can write outside its input queue, so
  its checkpoint is not a complete log of input.

### Dispatch's input log

`observe` takes a complete, ordered log of the writes to the pane instead of an acknowledgment. Only the tests and the
replays call it.

```rust
predict.observe(now, &state, Input { start, written, writes: &writes });
```

- `start` is the first supplied log position; `start + writes.len()` is the frame's exclusive boundary. A suffix may
  overlap earlier entries. A `start` beyond the previous boundary says that history is missing.
- `written` is this viewer's exact own-written offset at that frame. `Write { own, end }` is metadata, never key
  bytes. Start a new predictor when the pane or its input incarnation changes.
- Only keys the log says were written can be confirmed. Guesses are taken back when another source wrote since their
  baseline, or when history is missing; neither teaches backoff (`stats().attributed`, `unknown`). An overlap in time
  does not prove a cause; this errs against teaching a false failure.
- Once `observe` is used, going back to `update` is an assertion failure.
- **Learned columns:** a drawn guess that conflicts with the program's cells teaches the first column of the failed
  edit. Later guesses on that row and prompt draw only before it. This about halved the visible rollbacks in a shared mc
  command line. The limit gates drawing only, so confirmations and learning are not affected. A barrier key, a resize,
  foreign input or a log gap clears it.

## Model

- **An overlay, never a change to the server's state.** A guess is a span of cells on one row (the row's identity, the
  cells and the cursor before and after), made when the key is typed, on the row as the server last showed it plus the
  guesses before it. `draw` copies each drawn guess's cells onto the current row. Taking a guess back is dropping it.
  The cells are absolute, not an operation replayed on every state: the echo often arrives before its acknowledgment,
  and a replayed insert would then show twice.
- **What a key does** (`edit`) is written by the term crate's own terminal on a one-row copy of the line, so widths
  and clusters are the server terminal's. Text overwrites blank cells or is inserted, moving the text right of it into
  the first gap of 4 blank cells (a box's or a pane's border does not move). Backspace and Delete close the text up to
  its gap. Left and Right move by a character. Text typed onto faint cells (a placeholder, a suggestion) replaces
  them. Printable ASCII onto blank cells is written directly, with the same result.
- **Never guessed**: what reaches the last column (programs wrap their own ways), text of no width, anything left of
  where typing began on the row (a prompt or padding is not the user's text), and other keys (Enter, Tab, Escape,
  control keys, Up, Down: barriers).
- **Judging** (each `update`): a guess is confirmed, with every guess before it, when the state shows its cells (text
  and width; colors are the program's). One that changes no cell is judged by the cursor, and only as the first guess
  left. Nothing is taken back before the server says it processed the key. After that the first guess is taken back
  when its cells show something else, or after the grace when they still show what was there before, and every later
  guess goes with it. A guess whose line is gone is dropped without counting against its kind. States are told apart
  by content only: a mosh client applies each diff to the base the server names, so different states can carry the
  same version.
- **Keys not guessed wait**, with every key after them, until the server has processed every guessed key before them.
  Then the state is read for how much of the waiting text it already shows around the cursor, and the rest is guessed
  in a new context. A guess taken back sends its key and every later one back to wait the same way.
- **Backoff**: each kind of guess (text at the end, text inserted, a deletion, a move) learns on its own. After one
  was drawn and taken back, that kind needs twice as many confirmations as before, at most 64, before it is drawn
  again.
- **Moves and switches**: guesses follow a line that is drawn again on another row (codex draws its input box lower as
  what is above it grows). A guess is judged in the buffer it was made in. Another size drops every guess.

## The password rule

A typed character is drawn before the server shows it only when, since the last barrier key and on the same row, the
program has drawn one of the keys typed there, a visible character, exactly where it was guessed, replacing something
else. A prompt that does not echo never draws what is typed into it, so nothing typed into it is ever drawn.

- A context ends, and what it has not drawn yet stays hidden, at: a barrier key (Enter, Tab, Escape, control keys...),
  a guess taken back, another screen size, the cursor leaving its row or landing where no guess put it, the row's text
  changing left of where typing began.
- One relaxation, for a new line only: a context starts echoing at once when the same buffer, column and text left of
  the cursor (a visible character in it) is a prompt that echoed before, nothing but a hint is right of the cursor,
  the line is not the row a barrier key was typed on while the screen is as it was then (tmux's prefix, Escape:
  invisible mode changes), and the keys are not ones guessed again after a guess was taken back (`q` that quit a pager
  is not typed into the shell). Password prompts have their own text ("Password: ", "[sudo] password for user: "):
  they never match a shell's prompt. A prompt is forgotten when a guess drawn under it is taken back.
- `every_session_settles_and_draws_no_secret` checks every draw while `read -s`, Python's getpass, `openssl passwd`
  and whiptail's password box are typed into, on every simulated link.
- What the rule cannot cover: a program that stops echoing without a key the client sees as a barrier and without
  moving the cursor or changing the line left of the typing (no program observed doing that), and the keys typed
  within one round trip before such a switch reaches the client (no client can know earlier).
- What it costs: the first key typed on a line under a prompt never seen echoing waits for the program's echo (one
  round trip); on lines with nothing left of the cursor (an editor's new line, `cat`) every new line does.

## Agents (codex, claude, pi)

Stock mosh leaves prediction off for programs that draw a typed character later than about 50 ms after receiving it
(helper/protocol/spec.md, Phase 3), which agents do. Here a guess the program has processed waits its grace before it
is taken back, and drawn guesses are judged by their cells, not by when they come. So agents keep prediction.

codex keeps a part of the round trip over a stock mosh server: its placeholder reaches the client without the faint
attribute, so the first key is guessed as an insert, taken back unseen, and the line echoes from the second key on.

## Validation

`cargo test`:

- `fixtures/*.session`: real programs run in a pty with timing (shells, Python's REPL, editors, whiptail, mc, tmux
  with a second client, random keys into six line editors) and the term crate's agent recordings. Provenance:
  `fixtures/PROVENANCE.md`.
- `sim.rs` plays each session as the client of a mosh-like link sees it, with states lost, late and out of order.
  Every session ends exactly as the server's screen with nothing left guessed.
- `a_frozen_server_shows_only_what_it_then_draws`: while the server is stopped, every screen drawn is the frozen state
  but for the cursor's line, and that line is one the server then shows.
- Known exceptions, where drawn guesses are taken back: fish's autosuggestions, two clients typing into one line
  within a round trip, zsh without a configuration, a tty's own echo.
- `table` and `logged_table` (ignored; `cargo test -- --ignored --nocapture table`) print each session's counts and
  latencies.
- `compare/` (a separate package) replays a client session recorded in the bed, stock mosh's or ours, against this
  crate. In the bed over `ssp-client` (`helper/interop`) no drawn guess was taken back.

`cargo bench` times each call. There is no SIMD: nothing scans more than one row.

## Limits

- Canonical-mode programs (`cat`, `read` without readline, Python's `input()` without readline): the tty echoes cursor
  keys and Delete as `^[[D` and erases a wide character one column, so such guesses are taken back and their kinds
  back off.
- A stock mosh server has no alternate screen: a command that starts a full-screen program (`... | less`) may never
  show its echo in a state the client gets. Its guesses are dropped as gone.
- Keys typed while a barrier is on its way are guessed once it is processed, but only if what follows it is text.
- Programs that draw typed text later than the acknowledgment (fish 4, agents under load): guesses resumed after a
  barrier may be placed on a line not yet drawn. They are hidden and taken back, so such typing shows later, never
  wrong.
- Insert or overwrite is not learned per program: insert is guessed, and the gap rule decides how far text moves.
- A hint is recognized by the faint attribute only. Hints in a color (fish, zsh-autosuggestions) look like text.
- No guess spans rows (wrapping lines, multi-line input boxes growing).
