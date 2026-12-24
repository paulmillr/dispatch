# Replay

Tools that run a recorded capture ([helper/captures](../captures/README.md)) against the current code. The workflows
are in [docs/replay.md](../../docs/replay.md).

## Binaries

- **`replay-peer CASE START [--fixture-io SOCKET ROOT]`** is the app's replay: it serves the app's START-th helper
  start (from 0) of a recorded case on standard input and output, as `dispatch-helper local` would. The matching rules
  are at the top of `src/peer.rs`. A divergence ends it with the recorded frame it expected. `--fixture-io` asks the
  app's own fixture again for the Git observations the helper made through it.
- **`replay-worker`** (features `local`) and **`replay-parent-worker`** (the same binary built with
  `--no-default-features --features parent`) replay one helper capture each: the first a helper with local processes,
  the second the iPhone's linked helper, which has none (`case::linked`). Build them in two cargo invocations, as
  `scripts/build-ssh-helper.py` does: cargo unifies features within one. `dispatch-helper capture replay` starts
  `replay-worker` from its own folder, once per capture, and that starts the other when the capture needs it.
  - A replay drives the recorded passes and compares whole frames. What the reactor's parts did outside the link
    (files, ssh, UDP) comes from the capture's tape. Host I/O that is not on the tape is refused as `not replayable`,
    never run live.
  - A worker built with other features answers `wrong build`, a failure, never a skip or a difference.
  - `udp_replayed` is `true` when a UDP server ran its link again on the recorded datagrams and wrote the recorded
    ones byte for byte, `false` when its recording lacks them, `null` when the reactor had no UDP of its own.
- **`replay`** (default features) only reads: `summary`, `index`, `records` and `inspect FILE`;
  `window FILE START_NS END_NS [PREVIEW_BYTES]` (128 bytes a value, at most 65536); `journal CASE` lists a case's app
  links, their journal rows and whether the last one ends the journal. A cut capture prints its readable records and
  exits non-zero.
- **`replay-session record|replay|profile WORKER ROOT [--capture FILE] [--profiles BED --profile NAME]`** (feature
  `harness`) runs two real helpers over real UDP lanes with a public fixture key, on a clock of its own. `replay`
  compares every app frame and every datagram at its recorded place. `profile` runs the recorded calls over one of the
  bed's network profiles with fixed delay, rate and loss; it refuses jitter, reordering and dynamic events. Without
  `--apply` it only prints what it would do. Give it an isolated ROOT. Its times are the harness's own clock:
  `host_ms` is not host CPU time.

A capture that is complete is not thereby proven to replay, and separate captures' clocks share no zero.

Build the reading tool with `cargo build --offline --manifest-path helper/replay/Cargo.toml --bin replay --target-dir
"$BUILD"`.

## Scripts for a whole capture run

These read a run folder (`tests.json`, `cases.jsonl`: what `test/xcode.py --capture` leaves in `build/captures`),
preview by default and write only with `--apply`, into a new folder.

- **`debug.py RUN DispatchTests/CLASS/METHOD --reader BUILD/replay --work NEW`** prints the records around a failure,
  each capture on its own clock. It starts from an assertion the run recorded, else from
  `--anchor RELATIVE_CAPTURE@RECORD`; the app's runner records only starts and ends, so pass `--anchor`.
  `--offsets FILE` aligns clocks you calibrated yourself and labels them as given.
- **`cases.py RUN --proof REPORT --reader … --worker … --work NEW`** replays every passed case's helper captures and
  gives each one result: passed, diverged or not replayable. It succeeds only when every case passes and at least one
  ran over UDP. It needs, beside each `reactor-<pid>-<n>` capture, a `helper-<pid>-<n>` or `system-<pid>-<n>` capture
  of that process's system I/O. This helper writes neither (that I/O is on the tape), so it reports its cases as not
  replayable. For the corpus, use `dispatch-helper capture replay`.
- **`regress.py`** builds the reader and worker from `--tree` and sorts the cases into same, changed, diverged-io,
  broke, unreplayable and app-only. It uses `cases.py`, so it needs the same captures, and it runs on Linux only
  (cgroup limits, `taskset`, `prlimit`). Its build step expects a source tree with `helper`, `state`, `ssp`,
  `captures` and `messages` side by side, which is not this repository's layout.

## Tests

`cargo test --offline --manifest-path helper/replay/Cargo.toml --lib`, with `--features local` for the helper
adapters; `python3 -B helper/replay/cases.test.py`, `debug.test.py` and `regress.test.py`, with `TMPDIR` set to a
writable folder.
