# interop: Dispatch's mosh protocol against stock mosh

A mosh client and server built on `helper/protocol/ssp` (mosh's protocol, both roles) and `helper/term` (the screen
model), and their black-box interoperability with stock mosh 1.4.0: recorded stock sessions replayed into this side,
and every pairing with stock binaries, live and in the protocol bed. Everything here comes from running stock mosh and
reading its manual pages, never from its source. The helper's own mosh client (`dispatch-helper mosh-client`) is this
crate's.

## Pieces

| piece | what it is |
| --- | --- |
| `fixtures/` | stock sessions recorded in the bed (format in `fixtures/PROVENANCE.md`); `cases/`: observed stock behavior for reduced inputs |
| `generate.py` | records the corpus (`capture`) and writes the fixtures (`fixtures`) |
| `src/capture.rs`, `src/explain.rs` | reads a session back; says what a recorded client screen shows in terms of the states the client had received |
| `src/screen.rs` | `Screen`: Dispatch's terminal as ssp's screen model, with a stock client's rules for a stock server's host bytes, or drawn for a stock client |
| `src/client.rs`, `src/bin/ssp/` | `ssp`: a mosh client (`mosh --client=PATH`) and server (`mosh --server=PATH`, first argument `new`), with local echo from `helper/predict`. Both end as stock does (helper/protocol/ssp/spec.md 6.13), and the server holds its program until the first client state (2.7) |
| `src/sys.rs` | the system calls std lacks, for Linux and macOS |
| `compare.py`, `src/bin/compare.rs` | differential runs in the bed: the same cells over `mosh`, `ssp-client`, `ssp-server` and `ssp`, then the judge |

The server ends when the program's pty ends, not on the program's exit alone: a background process holding the pty
keeps the session.

## Server roaming

The policy is in helper/protocol/ssp/README.md, "Server roaming". Here the client resolves the server's name again
after 10 seconds without a fresh authenticated datagram, on one background worker. A blocked system resolver blocks
neither input nor shutdown.

Invoke `ssp HOSTNAME PORT` with the bootstrapped `MOSH_KEY`. For a wrapper that passes a numeric address, set
`DISPATCH_PROTOCOL_HOST` to the original hostname. The first destination still comes from the arguments; the name is
used only for later lookups. A literal address, as argument or in that variable, disables them.

With `DISPATCH_PROTOCOL_CAPTURE` set to a directory, the client writes `<pid>.ssp.jsonl` there: a JSON line for each
received datagram (`event: "receive"`, `at_ms`, `from`, `seq`, `authenticated`, `fresh`, `peer`, `moved`, `state`).
`seq` is null for an unauthenticated packet. `authenticated` with `fresh: false` is a replay. `peer` is the
destination after routing, so a confirmed move has `moved` true and `from` equal to `peer`. The record holds neither
the key nor terminal contents.

## Tests

`cargo test`:

- `corpus.test.rs`, over every recorded session: every screen the stock client showed is a state it had received, cell
  for cell; the server role decodes exactly what was typed; damaged streams never show a screen the server did not
  have.
- `pair.test.rs`: our server against a client with a stock client's rules, in memory, over a lossy link.
- `live.test.rs`, on loopback: every pair of client and server, stock and ours, shows the same screen and ends as
  stock does. It needs stock mosh and `script`, and `setsid` for one case, found on the PATH. A test without what it
  needs prints `NAME: skipped, needs PROGRAM` and passes.

## In the bed

Build `ssp` (`cargo +stable build --release`), then `helper/bed/bed.py run --ssp target/release/ssp --transport
ssp-client ...`, or the differential: `compare.py run --out DIR --ssp target/release/ssp --profile P --target T`.

Where this side and stock differ on purpose or by stock's quirks (what the differential reports):

- our server keeps the alternate screen (a program's exit restores the screen), stock does not;
- stock mosh-server ignores a whole SGR sequence holding a colon sub-parameter (`CSI 4:3 m`); ours applies it.

Our server costs more CPU than stock while typing, since each typed character is a new state and a diff, and less for
a burst of output.

## Limits

- The driver reads no ECN marks (`congested` is always false).
- The client's status bar has the notices of spec 10.1 only, not mosh-client's messages during its own shutdown.
- Recorded screens come from tmux: trailing spaces are not recorded, so their style is not compared.
