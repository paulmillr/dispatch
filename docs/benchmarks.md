# Dispatch benchmarks

Results are informational: no timing threshold fails a build. Every script takes `--help`.

## Unified runner: `scripts/benchmark.py`

Builds optimized production code, runs workloads serially in fresh processes (3 by default), keeps raw samples, and
compares runs.

```sh
python3 scripts/benchmark.py run --suite quick --environment hardware --desktop --label before
python3 scripts/benchmark.py run --suite quick --environment hardware --desktop --label after
python3 scripts/benchmark.py compare before after --output build/benchmarks/comparison.json
python3 scripts/benchmark.py run --suite full --environment vm --desktop --label full-before   # inside the VM
```

| Suite | Adds |
|---|---|
| quick | Chat history scrolling, code preview resizing |
| transcript | Cold chat mount, tab switching, streamed updates, wheel scrolling and idle cost |
| full | Space/tab switching, splits/resize, local/SSH/tmux/herdr input and scrollback, sidebar at 40/240 spaces, settings open/scroll (Extra, and Theme's color scheme gallery), terminal lifecycle, idle terminals, concurrent output while switching, dense chat paging |
| soak | Longer idle and mixed-output phases; `--duration` is seconds **per phase** |

- Every suite needs `--desktop`, prepared offline dependencies, a current generated project, and an unlocked, idle
  desktop. Use the [VM](vm_testing.md) or a dedicated Mac, never alongside another desktop test runner.
  `--environment` is only a label: the runner doesn't boot or control a VM.
- The `full` and `soak` SSH workload needs a root-owned sshd, because Release helpers always check for one. The runner
  uses the first running `dispatch-*` Lima VM that accepts a non-interactive SSH login (never `dispatch-manual-ssh`).
  Without one, it uses the loopback sshd if `sudo -n` works, as in the test VM. Otherwise it skips the two SSH
  workloads (`ssh-input-reply` and `ssh-terminal-scroll`) and says so. `report.json` records the choice as
  `ssh_backend`.
- Each test run gets a fresh private root, `/tmp/dt-bench` (`DISPATCH_TEST_ROOT`, `TMPDIR`), as `test/xcode.py` makes
  one: under `/var/folders/…/T/` the helper's hook sockets overrun macOS's 104-byte `sun_path`, the local helper exits
  and no terminal runs a command.
- Missing dependencies, skipped tests, failed assertions, incomplete reports, or source changes during a run fail it.
  Labels never overwrite existing runs. `--runs 1` checks the harness, not performance.
- Artifacts: `build/benchmarks/<label>/report.json` (revision, content hash, hardware/OS, tool versions, power,
  display, raw samples) plus per-repetition logs and xcresults.

**What the numbers mean**
- CPU and memory cover the test-host process only, not its children. Sampled peak RSS is a lower bound.
- Heartbeat gaps measure main-thread scheduling, not display frames. UI latency ends at layout/display submission or
  observed text, not scanout.
- Terminal lifecycle includes fixture window/runtime/tmux setup. It is not app launch time.
- `compare` prints median changes. The JSON adds p95 only at ≥20 observations and p99 at ≥1,000, and omits percent
  change for zero or negative baselines.
- `compare` rejects mismatched environment, configuration, SSH backend, suite version, duration, repetitions,
  metrics/units, or fixed sample counts. Never pool hardware and VM runs. Keep display, power, and tools fixed, and
  alternate before/after runs to probe noise.

**Adding a workload:** exercise production code and assert correct output. Keep fixture setup and compilation outside
timed sections. Register UI workloads in `QUICK`/`FULL` and their reports in `EXPECTED`, and bump `VERSION` whenever
fixtures, measurement boundaries, or semantics change. The helper's terminal engine is measured headless on recorded
streams by `cargo bench --offline --bench bench` and `--bench wire` in `helper/term`
([its README](../helper/term/README.md)); `helper/bin` has none of its own but the measurement under agent load
([below](#the-helper-under-agent-load)) and the UDP link's ([below](#a-host-over-udp-under-bulk-data)). Harness
self-tests: `python3 test/benchmark.py`.

## Specialized scripts

| Script | Measures | Notes |
|---|---|---|
| `benchmark-terminal-throughput.py` | Any terminal's consume speed, writer stalls, and CPU per MB | Run *inside* the terminal under test (Dispatch, Ghostty, Terminal.app…). `--ceiling`: the pty's own limit on this machine. `--self-test`: checks for loss or reordering (also an XCTest). Uses no Dispatch code. |
| `benchmark-terminal-fps.py --label L` | Distinct composited frames with contrast off/on | Hardware desktop. Frame-numbered output captured from its own window, so duplicate captures can't inflate FPS. Includes capture overhead, not panel scanout, and is capped by the display refresh rate. Output in `build/terminal-fps-benchmark/`. |
| `benchmark-long-chat.py --label L --foreground` | Native transcript reader and chat view on large synthetic JSONL | No CLI, network, or personal data. `--foreground` activates the isolated app and is required for UI measurements; omit it for reader measurements only. `--profile` timings are diagnostic only. |
| `benchmark-chat-frames.py --label L` | Mixed messages, expanded tools and streaming while scrolling; changed composited FPS, frame gaps, main-loop work, CPU and RSS | Three fresh Release processes; 120 Hz precise input; own-window capture. Identical harness required in both checkouts. `--profile` is diagnostic only. |
| `benchmark-chat-scroll.py SESSION --label L` | Scrolling a real, chosen Codex conversation | Uses personal history. Supports profiler captures. |
| `benchmark-host-scaling.py --label L` | 1–4 remote hosts with Thinking animation: scrolling, switching, typing, idle CPU | Needs `dispatch-perf-{1..4}` Linux guests from `scripts/ssh-vm.py`. `--backend tmux` (default) or `ssh`. |

`--no-build` reuses the last products. Use it only if their sources haven't changed. Build profiling is
[below](#build-profiling).

## Chat rendering

### Viewport trace (disappearing transcripts)

Enable **Settings → Extra → Troubleshooting → Diagnostics** (off by default; applies live). After a disappearance,
note the time and copy the logs before they rotate (2 × 4 MiB):

```sh
mkdir -p build/chat-viewport-capture && cp ~/Library/Logs/Dispatch/Diagnostics/* build/chat-viewport-capture/
```

`ChatViewportTrace` records geometry, row counts and scroll corrections on layout, input and visibility events, at
most 4 samples/s per viewport. It records no text, paths, hosts, or IDs; row IDs become in-memory HMAC tokens. Nothing
is uploaded. Write failures go to unified log `yachts.dispatch.app`/`ChatViewport`. Read the sequence, not a single
sample:

- Transcript rows > 0 but mounted rows = 0: realization gap.
- Mounted rows outside the clip rect: geometry/offset mismatch.
- Visible rows throughout (the sample's `markers` summary, taken from the document's mounted rows): content, drawing,
  or compositing. Row geometry doesn't prove pixels reached the screen; confirm with a screen recording or
  Instruments.

Leave the trace off for performance baselines. `DISPATCH_CHAT_VIEWPORT_TRACE=0` suppresses it without changing the
setting, and `DISPATCH_TESTING=1` disables the production sink.

Known causes, fixed: many rows leaving at once at the followed bottom, and very tall replies in a history that was
just opened, left a lazy stack showing only hidden rows, on macOS 27 only. `ChatBlankTranscriptTests` reproduces both
and checks the presented pixels of a tab switch; run it on a macOS 27 machine or guest. Row geometry can report the
settled position while the window server still shows an older frame. Already ruled out, so not worth auditing again:
theme, font, sanitization and colour scheme; the always-on `.mask`; Liquid Glass; opacity transitions; drawing loss on
occlusion, order-out or miniaturize; accessibility clients; estimate drift alone; search; the empty-conversation
placeholder; a new chat session; SSH reconnect resets; re-entering Chat during the mode transition.

### Measuring frame presentation

`benchmark.py --suite transcript` compares two transcript containers from separate checkouts on layout latency, CPU,
memory and main-actor gaps. It does not measure presented frames. For those, copy
`DispatchTests/ChatScrollingFrameBenchmarkTests.swift`, `DispatchTests/ChatScrollBenchmarkTests.swift` and
`scripts/benchmark-chat-frames.py` into both checkouts:

```sh
python3 scripts/benchmark-chat-frames.py --label renderer-before --runs 3 --duration 10
python3 scripts/benchmark-chat-frames.py --label renderer-after --runs 3 --duration 10
python3 scripts/benchmark.py compare BEFORE/report.json AFTER/report.json
```

- Six phases: mixed Markdown, code and tables; expanded tools; and 20 Hz streaming while reading history, each at
  2,400 and 6,000 points/s. All content is fictional. A fresh 1,000×740 window uses the fastest available display.
- Wheel input runs on its own timer; reports keep requested and achieved input rate. FPS counts changed transcript
  pixels in ScreenCaptureKit frames: it includes capture overhead and does not prove physical scanout.
- Main-loop work counts every busy turn, deferred drawing included, and the share over 8.33 ms. Document distance is
  only a guard: correcting estimated heights moves that coordinate without moving the visible anchor.
- Compile both checkouts first (`--build-only`), then measure serially on an idle desktop. Keep profiled runs
  separate. Source changes, failed workloads or missing frame samples fail the run. Artifacts:
  `build/chat-frame-benchmarks/<label>/`.
- One tree's runs differ by up to 26 FPS: the input timer is not synchronized with the display, and its phase is set
  by chance at each run's start. Use five or more runs, and compare the 95th percentile of the presentation gap as
  well as FPS.
- `nativeLayout` in each phase's raw JSON holds the document's counters: layout passes, roots replaced and kept, hosts
  built for the clip (`synchronousHosts`) and ahead of it (`deferredHosts`), sizing passes, and nested times that must
  not be added up. They compile only with `DISPATCH_BENCHMARK`.

What the measurements settled, on one Mac with a 120 Hz virtual display (macOS 27.2):

- The AppKit document delivers more frames than the SwiftUI lazy stack it replaced (58 to 80 captured FPS against 30
  to 59) and uses less CPU with expanded tools, more with mixed and streaming content. It does not sustain 120 FPS.
- Tried and dropped, no lower CPU: comparing a row's inputs before replacing its root; removing the layout flush
  before measuring; recycling host containers.
- Tried and dropped, slower: building rows right after the Core Animation commit (it fills the interval before the
  next input); pacing builds with a view's or a screen's display link (held delivery near 60 FPS).
- An asynchronous row must be measured again when its content grows, and never be the scroll anchor while it waits:
  expanded tools otherwise pushed the content down and built four times as many rows.

`benchmark-long-chat.py` (synthetic) and `benchmark-chat-scroll.py` (a real conversation) give repeatable runs; for a
real conversation without a network, use the
[offline Codex fixture](../test/README.md#offline-codex-scrolling-fixture). None of these reproduces full-screen,
Adaptive-refresh or SSH-specific issues. To measure those, capture in the failing environment:

```sh
xcrun xctrace record --template 'Animation Hitches' --attach <dispatch-pid> --time-limit 20s --output build/chat-profile/windowed.trace
python3 scripts/export-chat-rendering.py build/chat-profile/*.trace --output-dir build/chat-profile/exported
```

- Scroll for about 10 s, then repeat in full screen with the same display, refresh setting, section, and gesture.
- Use `Time Profiler` for CPU, in a separate capture. Keep instrumented runs apart from timing comparisons.
- Export with the recording Xcode or newer; older versions fail with `Missing features`.
- Traces contain paths and process metadata. Review them before sharing.

Report presented-frame intervals (median/p95/p99, long gaps) separately from app work (main-thread stacks, layout,
commits). The original bug had 8.3 ms app commits but 97.9 ms presented intervals, with zero Hitches reported.

### Reply and send cost

Measured as the main thread's CPU time in a Release build-for-testing in the test VM: two SSH hosts with remote tmux,
three fixture Claude chats each (`scripts/claude_fixture.py`, prompt `thinking tool long reply`), sampled every 50 ms.
A send is the 1.5 s after submit; a landing is 0.5 s before the reply's record to 2 s after; both less the idle rate
before. A send costs about 230 ms and a landing 240 ms while the window shows; ordered out, where the transcript is
held ([architecture](architecture.md)), 130 and 60 ms. About half of a shown landing is the reply's entrance animation
and a third the new row's first layout.

### Energy of a shown chat

`ChatEnergyBenchmarkTests` (disabled in every suite; run it by name) holds a 1,000×740 `ChatView` over 200 fictional
turns in seven ten-second states: idle at the bottom, busy without output, a 20 Hz stream while following and while
reading 60 rows up, idle in history, three seconds of wheel input, and the rest after it. It reports process and
main-thread CPU, `proc_pid_rusage` v6 energy, instructions, wakeups and run-loop time, and counts drawing and layout
calls by class in a last pass. `testChatTabSwitchingEnergy` switches between three chat tabs of 200 turns in the real
window. The VM has no energy or instruction counters and runs Debug, which inflates SwiftUI: compare states and trees
there, not absolute cost.

Main-thread CPU per 10 s in the VM: idle 0.02 to 0.05 s, busy without output about 0.1 s, streaming while following
5.4 to 5.8 s, streaming while reading history 1.6 s, 20 tab switches 3 s (100 ms each to show). What that taught:

- **The model is not the cost.** The same stream into a chat no view shows takes 0.05 to 0.12 s. The cost is the live
  row: layout, setting its text, measuring, drawing.
- **Measure one footer, not all.** Each record re-evaluated every candidate of the footer's `ViewThatFits`, which took
  58% of the samples while reading. The candidates share one `ChatComposerActivityState` that publishes only when the
  activity changes, and the clock has a slot of fixed size.
- **A switch builds rows**, about 23 ms more CPU than the old lazy stack: each row is its own `NSHostingView`. Keeping
  the last three transcripts alive across switches was tried and dropped: hosts that enter a window again lay out
  about as expensively as new ones, and each chat showed 15 ms later.
- **Text is typeset twice.** Measuring with the view's own layout manager instead of `boundingRect` was tried and
  dropped: line heights differ by up to 2 points on lines mixing fonts with emoji or CJK.

### Energy on hardware

Activity Monitor's Energy Impact and 12 hr Power, and `top`'s `POWER`, are CPU time on macOS 27: 100 is one core busy,
whatever it costs. `powermetrics`' `energy_impact` is another scale, about milliwatts. A core's cost depends on where
it runs: Dispatch's steady work (idle loops, terminal output) ran on the efficiency cores at about 0.4 W a core,
bursts and a followed stream on the performance cores at 3.5 to 4.6 W. On a Mac, `proc_pid_rusage` v6 (`ri_energy_nj`)
reads a process's CPU energy without sudo; summed over the app's coalition (`proc_pidinfo` `PROC_PIDCOALITIONINFO`:
the app, its helper, tmux, shells) it is what Activity Monitor puts on the app's row.

Orders of magnitude (AC power, 60 Hz headless display, November 2026): four idle terminals 3 mW; three terminals
printing 50 lines/s each 118 mW plus about 180 mW GPU; a shown chat following a 20 Hz stream 2.3 to 3.0 W (Debug); a
space or tab switch about 0.1 J. Energy varies up to 2× between runs at the same work: compare CPU and counts, not
single runs.

- **A followed stream's cost is reveal frames × Markdown × message length.** Removing any one takes away about 80%. It
  is what each frame runs over the whole message, not pixels.
- Hence the frame policy (`MotionRate`, `PowerBudget`): 60 frames a second on battery or behind another app, 30 in Low
  Power Mode, and a terminal's output alone at most 30 whenever any of these holds. Half the reveal frames halved a
  followed stream's power.
- Hence the reading hold (`ChatSession.TranscriptHold.reading`): records far below a reader wait up to 0.25 s for the
  next presentation, a third to nearly half of the CPU while reading.

## The helper under agent load

`helper/bin/tests/process/energy.rs` measures what a local helper costs while agents run in its panes: real Claude
Code and Codex (the pinned `build/test-tools` ones) against their loopback fixtures, in a helper with a private root,
no app. It reads the helper's CPU time and interrupt wakeups with `proc_pid_rusage` (all its threads, the discovery
workers included) and prints `ENERGY <phase> <metric> <value>` lines. Ignored by default; run it by name, best against
a Release helper (`DISPATCH_TEST_HELPER`), on an otherwise idle Mac:

```sh
cd helper && cargo build --release --offline -p dispatch-helper --bin dispatch-helper
DISPATCH_TEST_HELPER=$PWD/target/release/dispatch-helper DISPATCH_TEST_CLAUDE=$PWD/../build/test-tools/bin/claude \
  DISPATCH_TEST_CODEX=$PWD/../build/test-tools/bin/codex DISPATCH_ENERGY_SECONDS=30 \
  cargo test --offline --test process energy:: -- --ignored --nocapture --test-threads 1
```

- `energy_claude_agents`: 20 panes (the Claude fixture server, five Claude Code agents, fourteen shells), the chat
  list and each agent's chat (listing and open records) open, three turns each. Phase `idle`: nothing happens for the
  window. Phase `busy`: every agent is asked again whenever it is idle (`thinking long reply`), four agent terminals
  shown.
- `energy_codex_stream`: a Codex conversation seeded with 40 turns (`scripts/seed-codex-history.py --paragraphs 6`),
  resumed in a pane with its chat open, streams a 4,800-character reply (one 12-character delta every 20 ms); a shell
  in another shown pane is typed into every 200 ms and each echo timed (`echo_ms_*`).
- `energy_pi_flood`: Pi in a tmux pane with Dispatch's bridge, its chat open, streams about 150 KB (the Messages
  fixture's `flood`, a 32-character delta every 2 ms; `DISPATCH_ENERGY_DELAY` changes it, 0 for as fast as Pi reads)
  while a shell is typed into as above. Prints the chat notifications and their megabytes, by kind. Needs
  `DISPATCH_TEST_PI` (the pinned `build/test-tools/bin/pi`).

Repeat each run at least three times and compare helpers run in one sitting: the same helper measured 4.9% and 6.9%
busy on one day. Release helper, December 2026: idle 0.7 to 0.9% CPU and 68 interrupt wakeups a second, busy 5 to 7%,
stream 4.4 to 8% with a typed echo in another pane at 2 ms, Pi flood 9 to 12% with 7 MB of chat notifications (181 MB
before chat values were paced by size, which froze an SSH link). Discovery paced to one print-started scan a second is
what brought busy down from 18%.

### The chat list in the app

`ChatEnergyBenchmarkTests/testChatListCostUnderAgentLoad` measures what the host's chat list costs the Mac app: 18
tabs on the local host, five running Claude Code and one Codex (a seeded history) against their loopback fixtures,
twelve plain shells; three passes of `idle` (20 s, every agent idle) and `busy` (30 s, each Claude agent asked again
two seconds after it answers, Codex streaming a long reply). It counts the `chat.list` values the links take and their
handling time on the main actor (`ChatLink.listsTaken`, DEBUG only), their bytes, one state's decode time (the link
decodes off the main actor, once per value), and the test host's and the helper's CPU. Disabled in every suite:

```sh
python3 test/vm.py --vm disp1 test --live DispatchTests/ChatEnergyBenchmarkTests/testChatListCostUnderAgentLoad
```

One list per host (`ChatLink.share`) took 1.2 to 1.8 values a second where one list per tab took 23 to 34, and 3 to 4
KB/s instead of 53 to 78 (Debug, VM). Handling and decoding stay under 2 ms a second either way; the spread in process
CPU follows the agents' load.

## A host over UDP under bulk data

`energy_udp_bulk` (`helper/bin/tests/process/energy/udp.rs`, beside the agent-load bench above) opens a host on UDP
through the ssh fixture the process tests use (the host is this Mac, its helper the one under test), reads a 20 MB
file from it (`files.read`) and stores a 4 MB attachment on it (`chat.attachment.put`), both of bytes that do not
compress. For each phase it prints the time, the throughput and, for each helper process (`local`; `ssh`, the viewer's
end of the UDP link; `udp`, the host's server), its CPU in milliseconds and per wall second and its interrupt wakeups
(`proc_pid_rusage`). With `DISPATCH_UDP_DELAY` (ms each way) or `DISPATCH_UDP_RATE` (bits a second each way) the
datagrams cross a shaped path in the test's own process (`Shaper`: the viewer reaches the host at `[::1]`, the server
listens on `127.0.0.1` at the same port; a bottleneck queue of 1000 datagrams, then the delay, as netem's), no root
needed; without them, loopback directly. `DISPATCH_UDP_PHASES=up` runs the upload alone. Ignored by default; a Release
helper, on an otherwise idle Mac, three runs each:

```sh
cd helper && cargo build --release --offline -p dispatch-helper --bin dispatch-helper
DISPATCH_TEST_HELPER=$PWD/target/release/dispatch-helper DISPATCH_UDP_DELAY=25 DISPATCH_UDP_RATE=20000000 \
  cargo test --offline --test process energy::udp:: -- --ignored --nocapture --test-threads 1
```

On loopback a phase takes well under a second and its numbers scatter; compare `cpu_ms` there, and the shaped path (25
ms each way, 20 Mbit/s: a home line) for CPU per second.

On the shaped path a Release helper takes 8.7 s for the 20 MB down and 1.75 to 2.2 s for the 4 MB up, with about 270
ms and 60 ms of CPU in the viewer's `ssh` process (December 2026). A whole core in the upload means a sender spinning
past the 1 MiB window. The upload's time is bimodal: it depends on what the uploading side's pace learned from the few
pings of the download before it. Asking for more acks to teach it sooner was tried and dropped: uploads took 2.5 s.
The pace costs a short upload its ramp-up, and in return a keystroke during it is echoed in about a round trip
([helper/bin](../helper/bin/README.md)).

`energy_paced_idle` (same file) opens a host on ssh's channel (`--pipe`), makes one call, has the test say what it
took as the app does, then leaves both links idle for `DISPATCH_ENERGY_SECONDS` (30 by default): the bytes the app's
link received a second and each helper's CPU and wakeups. An idle paced link sends about 0.4 bytes a second and wakes
the pane's `dispatch-helper ssh` 0.05 times a second; the other helpers' 30 to 40 wakeups are their own timers.

## The UDP link on a simulated path

The lanes of both ends over a path simulated on a clock of its own (`helper/bin/src/udp/fixture.rs` `Path`: per
direction a delay, jitter, a rate with netem's queue, loss, duplicates, reordering), deterministic for a seed and run
in well under a second, so before and after compare exactly. Four measurements, run by name:

```sh
cd helper && cargo test --offline -p dispatch-helper --lib bench_ -- --ignored --nocapture
cd helper && cargo test --offline --release -p dispatch-helper-udp --lib bench_ack_handling -- --ignored --nocapture
```

- `bench_typing_on_slow_3g`: the bed's `devtools-slow-3g` profile (1000 ms and 400 kbit/s each way), two minutes of
  typing (words of six keys 150 ms apart, 1.5 s between words; each key answered with its result and a screen of a
  root and a 300-byte chunk): payload given to the lanes, bytes sent both ways and their ratio, echo times, each
  side's losses, probes and copies, and the steps where the lanes woke for nothing (`idle_wakeups`).
- `bench_echo_during_upload`: a 3 MiB call from the viewer and a key 200 ms later answered with a screen, over 20 and
  2 Mbit/s paths of 25 ms each way: the echo's time from the key, when the upload came, the bytes each side sent.
- `bench_exchange`: 200 commands of up to 3,000 bytes answered with results of up to 5,000 bytes, over 1000 ms (with
  and without 5% loss, and slow-3g's rate) and 50 ms paths: whether everything came in order and was acknowledged, and
  the bytes sent against the payload.
- `bench_ack_handling` (`helper/udp/src/conn.test.rs`): 100,000 datagrams one way between two connections; the time
  the sender spent opening the receiver's acks, per datagram, and the most numbers an ack listed.

The simulation does not discover the path's MTU (every datagram is 1,200 bytes at most) and its screens are made up;
the bed (`helper/bed`, Linux) measures the real thing.

## SSH traffic of a remote host

Measure on the SSH host, not the Mac: `nettop -P -x -L 12 -s 5 -J bytes_in,bytes_out,packets_in,packets_out` filtered
to the `sshd-session: <user>@…` process the app's ControlMaster connection owns (one process carries the helper
channel and every terminal). `tmux list-windows -F '#{window_index} #{window_activity}'` before and after says which
panes produced output; `tmux capture-pane -p -t %N | wc -c` sizes a screen. With five Claude Code panes, two of them
busy, a quiet link carries well under 1 KB/s to the host and a few KB/s back, in bursts: what the agents print. Tens
of KB/s towards the host mean the app is publishing screens the helper could read itself.

## Build profiling

Keep DerivedData. `python3 scripts/profile-build.py --label L [--clean] [--diagnostics] [--cache]` writes to
`tmp/profiling/compilation/`, and `bash scripts/build.sh -showBuildTimingSummary` lists build tasks. Compiler caching
(`COMPILATION_CACHE_ENABLE_CACHING=YES SWIFT_ENABLE_EXPLICIT_MODULES=YES`) speeds clean builds (about 55 s to 4 s once
the cache is warm) but slows every edit (about +0.8 s for a body change, 15 s to 22 s for an interface change), so
it's opt-in.

## Profiling and debugging recipes

These are throwaway setups: the probe test, extension or script lives in `tmp/` or a scratch worktree and is removed
afterwards.

### SwiftUI redraws on the Mac

- Attach `xcrun xctrace record --template SwiftUI` (or `Time Profiler`) to the XCTest host's pid. The probe test
  writes its pid to a file and **waits for a `ready` file before it creates any window** (views created before the
  attach show as "[unknown view: created before tracing started?]"), and **waits for a `release` file after its last
  phase**: stop xctrace with SIGINT first, since a host that exits while recording leaves the trace's log data
  incomplete.
- Points of Interest signposts come back empty under attach. Align phases by printing `Date().timeIntervalSince1970`
  and subtracting the trace's `<start-date>`. Export with `xctrace export --xpath` (`swiftui-updates`,
  `time-profile`); rows use id/ref deduplication, so resolve refs while streaming (about 600 MB of XML for 60 s).
- Instruments inflates SwiftUI time. For CPU numbers, build Release for testing
  (`ENABLE_TESTABILITY=YES ENABLE_HARDENED_RUNTIME=NO`, as `scripts/benchmark.py` does) and measure each phase
  in-process with `getrusage` and the main thread's `thread_info`. If an incremental Release rebuild leaves the test
  bundle with "different Team IDs", build clean.

### Animations frame by frame

- **Mac:** append a throwaway test that mounts the real view (`ChatView`) in a borderless window, makes the change the
  way the coordinator does, and loops `SCScreenshotManager.captureImage` about every 5 ms. Write a GIF at real timing
  and a contact sheet (every frame for the first 60 ms, then every 30–40 ms) under `build/`. Captures need the test
  host's Screen Recording permission, so this runs on the host, live.
- **iPhone:** host the real view in a 402×874 `UIWindow` inside a unit test and take
  `window.drawHierarchy(afterScreenUpdates: false)` about every 16 ms; in-flight animations and zoom transitions show.
  Activate buttons with `accessibilityActivate()`; drags cannot be driven this way.

### CPU of iPhone and Watch views in the simulator

Measure, don't judge by feel: launch a Release simulator build with `simctl launch` (environment through
`SIMCTL_CHILD_*`), feed it a fixed workload (a debug hook that replays a fixture snapshot every second), and read
`ps -o time= -p <pid>` deltas, plus the device's `backboardd` for render-server cost. `xcrun xctrace record --device
<udid> --attach <pid>` (Time Profiler) gives the stacks. The simulator caps at 60 fps; devices run 120.

For iPhone motion and pacing, repeat each five-second interval in a fresh process and reverse the workload order
on the second pass. Keep injection outside the measured rendering path by preparing whole states and records first.

- Stream 60 changing terminal states/s at the usual 30 fps output setting, after the input window expires.
  Inspect p99 gaps between successive Metal completions and count gaps over 50 ms. An average near 30 can hide
  periodic missed frames. Completion timing excludes scanout.
- Stream a single paragraph at 20 records/s, 36 characters per record, with the normal 250 ms presentation hold.
  Count `ChatTypingParagraph` image renders per arrival and display-link callbacks. Repeat behind the Shells sheet,
  where the transcript should advance without typing callbacks. In Low Power Mode compare prose with a growing
  code fence and table, including the first 12 lines or rows before batching.
- Measure a waiting working row in Low Power Mode during its first five seconds and again after ten seconds
  without a transcript change. Include the simulator's render server, where most of the cost appears.
  Check energy and presentation on a physical phone before drawing conclusions about battery life.

### The first terminal on the iPhone

What a process's first terminal costs the main thread ([iPhone](ios.md#behaviour), The first terminal). Metal's shader
cache goes with the app, so `simctl uninstall` and `install` before a launch measure an install or update; without
them, a later launch. A throwaway probe prints milliseconds since the process started (`sysctl` `KERN_PROC_PID`'s
`p_starttime`) at `didFinishLaunching`, the prewarm's start and end and around the terminal session's creation, each
followed by `fflush(stdout)` (stdout to a file is buffered); `simctl launch --stdout=<file>` collects them.
`-DispatchTabsSample YES -DispatchTabsShow tab:herdr:app:2` shows a terminal with the first frame, and
`DISPATCH_MOBILE_DEMO=1` with `-DispatchTabsScript "spaces,tab:herdr:billing:2"` opens one 3.5 s in. In the simulator
(Debug) the prewarm at launch brings the first terminal after an install from 600 to 990 ms down to about 10 ms, or
410 ms when it shows with the first frame; a later launch takes about 5 ms.

### SSH over a slow or lossy link

The Lima guest's sshd is reached over vsock, so `tc netem` on the guest's interfaces changes nothing for `limactl`'s
forwarded port. Shape the guest's loopback instead and reach it through a tunnel:

```sh
ssh -N -L 127.0.0.1:2223:127.0.0.1:22 -p <sshLocalPort> -i ~/.lima/_config/user user@127.0.0.1 &
limactl shell <vm> -- sudo sh -c 'ip link set lo mtu 1500; ethtool -K lo tso off gso off gro off;
  tc qdisc replace dev lo root netem delay 300ms 30ms loss 3% rate 2mbit limit 20000'
```

Connections to `127.0.0.1:2223` then cross the shaped loopback (delay and loss apply per direction). Change or clear
the qdisc through `limactl shell`, never through the tunnel (a 100 % loss profile could not be cleared), and restore
`mtu 65536` afterwards. `test/helper-stdio.py`'s fixture session speaks the phone's `--stdio` channel over such a
port.

### A frozen terminal tab

Measure the I/O before theorizing. While typing into the frozen tab,
`sudo fs_usage -w -f filesys <app pid> <helper pid>` and sum the `B=` bytes per descriptor: equal counts at every hop
mean input and output flow. Then `sample <app pid>`: each terminal has a poll thread and two condition-wait threads,
and its render thread is the `CFRunLoopRun` thread created just before them; a set without a render thread means the
render thread ended (a run loop returns once it has no sources left, which is why the render thread keeps a port on
it). A tab that draws once on resize points at the display link or render thread, not I/O. Find the app with
`pgrep -f MacOS/Dispatch$`: `pgrep -x Dispatch` also matches the `Dispatch --ssh-launch` children.
