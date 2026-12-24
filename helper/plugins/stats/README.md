# dispatch-protocol-stats

Stats (helper/protocol/spec.md, "Stats"): a host's reads, sent from server to client without the client asking, every
send all of them. They go as the part's notifications (`messages::api::notify::Stats`, the `stats*` entries of
`helper/protocol/messages/api/<N>.json`):

- `stats.sample`: CPU, per-core readings, the 1-minute load, memory;
- `stats.processes`: the processes the app shows;
- `stats.disk`: the first disk, home's.

Each carries what the app's stats view draws (Dispatch/Views/HostStatsView.swift) and nothing more. Pure: no I/O, no
timers. The driver (helper/bin `parts/stats.rs`) makes the reads, keeps the time and sends. A Mac's per-core slots are
present on the first read (zero each); the aggregate CPU stays unavailable until the next read measures a rate.
Without the stats permission nothing is sent.

A read is cheap and every send is a fresh one, so a lost send is never sent again: the next one replaces it. Over UDP
that is helper/protocol/state's `Recovery::Replace`.

## Schedule

- By the time since the last `stats.get`: under 5 min every 1 s, under 15 min every 10 s, under 1 h every 1 min, else
  (and when never asked) every 5 min. An app that wants the fast rate to stay sends `stats.get` again once a minute.
- A `stats.get` asks for a send now, but never sooner than 1 s after the last one: a shorter window is below the
  counters' resolution and measures wrong rates.
- A late poll sends once and counts from then.

## API

- `Schedule` (one per client): `apply` for `stats.get`, `poll(now)` says whether a send is due, `next()` when the next
  one is.
- `shown(processes)`: the top 3 by CPU (finite only, the higher first, then the lower pid), then the top 3 by memory
  not among them. Either of the app's lists reads the same from these as from every row. `truncated` stays the
  helper's.
- For UDP: `encode(send)` is a send as one value, `carry` makes state's pieces `stats.root` and `stats.chunk`,
  `carried` takes them back and `decode` gives the send's notifications. A send with a piece lost is dropped when the
  next one's root comes.

## Tests

`cargo test`. `fixtures/generate.py HELPER REPLAYS` prints the stats results of three recordings (remote Linux, remote
macOS, local) into `fixtures/reads.txt`, each headed by its path and SHA-256.
