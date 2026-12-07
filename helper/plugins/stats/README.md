# dispatch-protocol-stats

Stats (spec "Stats"): a host's three reads, sent from server to client without the client asking, every send all three.
They go as the part's notifications (`messages::api::notify::Stats`, from `helper/protocol/messages/api/1.json` `stats*`):
- `stats.sample`: CPU, per-core readings, the 1-minute load, memory;
- `stats.processes`: the processes the app shows;
- `stats.disk`: the first disk, home's.

Each carries what the app's stats view draws (Dispatch/Views/HostStatsView.swift) and nothing more. Pure: no I/O, no
timers. The driver (helper/bin `parts/stats.rs`) makes the reads, keeps the time and sends.

Native Mac core slots are present on the first read (zero per core); aggregate CPU stays unavailable until the next
read measures a rate. The notification preserves those independently, without a priming read.

A read is cheap and every send is a fresh one ("stats always re-read"), so a send that is lost is never sent again
("stale stats never retransmitted"): the next one replaces it. Over UDP that is helper/protocol/state's `Recovery::Replace`.

## API

- `Schedule` (one per client): `apply(&command::Stats::Get(..), now)` for `stats.get`. `poll(now)` says whether a
  send is due now, and `next()` when the next one is. Times are since the protocol started.
- `shown(processes)`: the processes the app shows (`SHOWN` = 3 of each of its two lists, HostStatsView.swift:192).
  - First the top 3 by CPU: a finite one only, the higher first, then the lower pid.
  - Then the top 3 by memory not among them: the more first, then the lower pid.
  - Either list reads the same from these as from every row. `truncated` stays the helper's ("partial" in the view).
- A send for UDP, where it may not fit one datagram, goes as helper/protocol/state sends a value (`state` is re-exported for
  the driver): `encode(send)` is its value (its notifications framed as the link frames envelopes, route 0);
  `State::send(0, value, Recovery::Replace)` gives its root, then every chunk, a new version each send; `carry` makes
  each a `stats.root` / `stats.chunk`.
- The helper that reached a host over UDP keeps one `Replica` for it. `carried(value)` is a piece of a send as state's
  notification (else the whole notification back); `Replica::apply` says when the send is whole (its root's hash);
  `decode(replica.state().bytes())` gives the send's notifications as framed (one this side does not read passes on).
  A send with a piece lost is dropped when the next one's root comes; nothing is asked.

## Schedule

- A send is due at once, then by the spec's timings since the last get: <5 min 1 s, <15 min 10 s, <1 h 1 min,
  >= 1 h 5 min. Never opened counts as opened infinitely long ago, so every 5 min.
- An app that wants the fast rate to stay sends `stats.get` again once a minute.
- A late poll sends once and counts from then.

## Limits

- Without the stats permission the reads fail, and there is nothing to send (the driver's).

## Tests

`cargo test`:
- `schedule`: the sends over 3 h with two gets, and late polls.
- `shown_is_what_the_app_shows`: every recorded read against the app's own two sorts.
- `pieces_give_back_whole_sends_or_nothing`: a big send's pieces in any order give it back exactly. With any one piece
  lost: nothing, the next send whole, then the late piece changes nothing. Whole notifications are not pieces.

Fixtures:
- `fixtures/recordings/` holds three recordings from Dispatch's replay corpus (remote Linux, remote macOS, local).
- `fixtures/generate.py` prints their stats results into `fixtures/reads.txt`, each recording headed by its path and
  SHA-256.
