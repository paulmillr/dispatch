# interop: Dispatch's mosh protocol against stock mosh

Black-box interoperability of `helper/protocol/ssp` (mosh's protocol, both roles) and `helper/term` (the screen model) with
stock mosh 1.4.0: recorded stock sessions replayed into this side, a client and a server built on the two crates, and
every pairing of them with stock binaries, live and in the protocol bed. Everything here comes from running stock mosh
and reading its manual pages, never from its source.

## Pieces

| piece                  | what it is                                                                                   |
| ---------------------- | -------------------------------------------------------------------------------------------- |
| `fixtures/`            | stock sessions recorded in the bed: datagrams both ways, the key, keys typed, the client's screens (format in `fixtures/PROVENANCE.md`); `cases/`: observed stock behavior for reduced inputs |
| `generate.py`          | records the corpus (`capture`, through `helper/bed --record`) and writes the fixtures (`fixtures`) |
| `src/capture.rs`       | reads a session back                                                                         |
| `src/screen.rs`        | `Screen`: Dispatch's terminal as ssp's screen model: for a client of a stock server, a stock client's rules for host bytes (`Profile::MOSH`); for our server, program output read as a stock server reads it (no grapheme clusters, a stock server's answers) and drawn for a stock client; each state's snapshot made once; `Grid`, the form screens are compared in; `recorded`, a recorded screen read as a grid |
| `src/explain.rs`       | what a recorded client screen shows in terms of the states the client had received          |
| `src/sys.rs`           | the system calls the driver needs and std lacks (poll, window size, raw mode, pty, signals as events); Linux |
| `src/bin/ssp/`         | `ssp`: a mosh client (`mosh --client=PATH`) and server (`mosh --server=PATH`, first argument `new`) on the two crates (the client's local echo: `helper/predict`). The server holds its program until the first client state (helper/protocol/ssp/spec.md 2.7). Both end as stock does (spec 6.13): the server when the program's pty ends or fails (never on the program's exit alone: background processes holding the pty keep the session), on `SIGTERM`, `SIGINT`, `SIGUSR1` (held back by `MOSH_SERVER_SIGNAL_TMOUT`) or `MOSH_SERVER_NETWORK_TMOUT`; the client on its quit keys, end of input, `SIGTERM`, `SIGINT`, `SIGHUP`, `SIGPIPE`, or no server state within 15 s; it shows mosh-client's status bar (spec 10.1), prints `[mosh is exiting.]`, and exits 1 with mosh-client's warning (or its connection failure message) when the end was not acknowledged; fatal errors (the key's block budget, the client's window size unreadable) end either at once |
| `src/bin/compare.rs`   | the differential's judge: each cell over another transport against stock's                  |
| `compare.py`           | differential runs in the bed: the same cells over `mosh`, `ssp-client`, `ssp-server`, `ssp` (cases.json), then the judge |

## Server roaming

When invoked with a hostname, the client retains it and resolves it again after 10 seconds without a fresh
authenticated datagram. Lookups run on one background worker (`resolve::Worker`), with retries from one second up to
one minute. Up to four new addresses receive unchanged copies of the next datagrams alongside the current address;
the first fresh authenticated reply chooses the new address. A healthy link does no lookup. IPv4, IPv6 and scoped
IPv6 literals never request another lookup. Sockets and send budgets follow all active address families.

The pure policy and address-aware client adapter live in `ssp::roam` and `ssp::mosh::Roaming`; the event loop supplies
DNS results and `recv_from` sources. A blocked system resolver does not block input, sends or shutdown; one lookup
may remain on its worker until the system call returns, and then the worker exits if the client has closed.

Invoke `ssp HOSTNAME PORT` with the bootstrapped `MOSH_KEY`. For a wrapper that passes a numeric address to `ssp`, set
`DISPATCH_PROTOCOL_HOST` to the original bootstrap hostname on the wrapper command. The initial destination still
comes from the client's HOST/PORT arguments; the retained name is used only for later lookups after silence.
An explicit literal in `DISPATCH_PROTOCOL_HOST` disables later lookups, as a literal argument does.
A server bound to a removed address may still be unreachable; wildcard and explicit bind modes need separate tests.

With `DISPATCH_PROTOCOL_CAPTURE` set to a directory, the client writes `<pid>.ssp.jsonl` there (the bed supplies this
directory for recorded runs). Each receive produces a complete JSON line containing `event: "receive"`, `at_ms`
(milliseconds since this client started), `from`, `seq`, `authenticated`, `fresh`, `peer`, `moved` and `state`.
Authentication and freshness come from the verified datagram counters before and after receive; `peer` is the
selected destination after routing. A confirmed move has `authenticated`, `fresh` and `moved` true, with `from` equal
to `peer`. Replays can authenticate with `fresh: false`; an unauthenticated packet has `seq: null`. An authenticated
sequence number can be matched to the datagram header in a packet capture. The record contains neither the key nor
terminal contents, uses relative time, and is available in both ordinary and `observe` builds. Recording is optional
and each line is written immediately, so it survives the bed ending the client process.

## Tests

`cargo +stable test` (stable Rust, no dependencies but `ssp`, `term` and `predict`):

- `corpus.test.rs`, over every recorded session:
  - every screen the stock client showed is a state it had received, cell for cell (text, style, cursor): the newest,
    an older one not yet drawn, a later one (its local echo prediction, confirmed later), a frame caught mid-draw, or
    under its own notification bar; each session ends on the newest state; a screen one cell off is not explained;
  - the server role decodes exactly what was typed and every resize;
  - our server sends every code point a program printed, as a stock server does (`cases/E2.json`);
  - damaged streams (lost, doubled, swapped, cut short, bit-flipped datagrams) never show a screen the server did not
    have.
- `pair.test.rs`: our server against a client with a stock client's rules, in memory, fed real program output
  (`helper/term/fixtures/*.stream`) with resizes and a lossy link: once settled, the client shows exactly the server's
  screen as a stock client can show it; scrolling output that loses one datagram catches up at the next message, as
  under a stock server (whose messages during such output all start from the acknowledged state).
- `live.test.rs` (needs stock mosh and `script`, util-linux's or the BSD one of a Mac, and `setsid` for the
  program-in-its-own-session case; found on the run's PATH and run by full path, so Homebrew's mosh on a Mac counts;
  a test without what it needs prints `NAME: skipped, needs PROGRAM` on standard error and passes): on loopback, every pair of client and server, stock
  and ours, shows the same screen and ends cleanly; `ssp -c` counts colors as `mosh-client -c` does; a stock client
  shows what our server draws where terminals' rules differ; our client of a stock server holds the server's screen
  through the frame generator's traps (helper/protocol/ssp/spec.md 8.6, traps 1 and 4); a stock client ends with the same
  row (a flag, then cells written over it) from either server (`cases/E1.json`); our server ends as a stock one does
  for each way a server ends (spec 6.13: a stop before any client, `SIGTERM`, `SIGINT`, `SIGUSR1` with and without
  `MOSH_SERVER_SIGNAL_TMOUT`, `MOSH_SERVER_NETWORK_TMOUT`; the program's exit with a background job in its process
  group, in its own session, or ignoring the hangup) and holds its program until the client comes; our client ends as
  mosh-client for each way a client ends (`SIGTERM`, `SIGINT`, `SIGHUP`, `SIGPIPE`, quitting while the server is
  frozen, quitting after the server fell silent, with the last-contact bar; a silent port: the bars, the give-up after
  15 s and the connection failure message; no terminal: at once). On a Mac, where BSD `script` holds the client, a
  client stopped past `MOSH_SERVER_NETWORK_TMOUT` ends once continued, stock's as ours; there ours must end as stock's.

## In the bed

Build `ssp` (`cargo +stable build --release`), then `helper/bed/bed.py run --ssp target/release/ssp --transport
ssp-client ...`, or the differential: `compare.py run --out DIR --ssp target/release/ssp --profile P --target T`.

Where this side and stock differ on purpose or by stock's quirks (what the differential reports):

- our server keeps the alternate screen (a program's exit restores the screen), stock does not;
- stock mosh-server ignores a whole SGR sequence holding a colon sub-parameter (`CSI 4:3 m`); ours applies it;

## CPU against stock

Our server and mosh-server under a stock client, the bed's `clean` profile, the same steps (`shell`, `screen`), 7 runs
each, median CPU time of the server process (ms):

| step                                                   | mosh-server | ours   |
| ------------------------------------------------------ | ----------- | ------ |
| type (19 keys and Enter, 150 ms apart)                 | 9           | 23     |
| burst (20000 lines)                                    | 33          | 20     |
| paint (a full screen of styled text)                   | 4           | 6      |
| start, command, history, alternate, shrink, grow, quit | 0 to 4      | 1 or 2 |

Ours costs more while typing: each typed character is one new state and one diff, and Dispatch's terminal draws it
in about 0.5 ms on a 120x40 screen (`render` 303 us, of which its `degrade` 203 us, its model of the client 17 us, the
rest comparing rows; plus 203 us to degrade the state the diff starts from; medians of 9 runs). Every state is
snapshotted and degraded once, compared by version, and not drawn at all when its screen did not change.

## Limits

- The driver is Linux only (`sys.rs`); it reads no ECN marks (`congested` is always false). The client's local echo
  is `helper/predict`'s. The client's status bar has the notices of spec 10.1 only (not mosh-client's "Exiting on user
  request..." or "Signal received..." during its own shutdown), and shows the last-contact age from 6.5 s on (a stock
  client, waking up less often, up to 3 s later).
- Recorded screens come from tmux: trailing spaces are not recorded, so their style is not compared.
