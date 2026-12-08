# Capture and replay

Tests replay recorded I/O by default: a test with a recording in `replays/` runs without helper, SSH, agents or real time. A test without one runs live, and live runs of passed tests can be recorded into `replays/` after the checks below. Release builds and archives contain no capture or replay code (Swift `DEBUG`, Rust `capture` feature).

**What is recorded.**

- The **app journal**: everything the app exchanges with the outside world in one test: helper connections (bytes both ways), terminal ptys, commands it runs, files it reads and writes, what it observes (process state, file existence, the time), its own waits (`System.sleep`) and the test's steps.
- One **helper capture** per helper process the test started: its startup facts, every I/O request and its result, its end (return status, handoff or signal). Helpers on SSH hosts (the Mac's own test sshd, the Linux test host) write theirs there; each test collects them when it ends.
- Both use one format: zstd around length-prefixed frames of binary values (`helper/captures/trace/src/trace.rs`). Bytes stay bytes. Live captures are zstd level 1; the corpus keeps them at level 9 with `--long=27` (`.rpl.zst` either way: `Vendor/Zstd/PROVENANCE.md`), whose 128 MiB window stores a payload recorded again and again (the helper binary the bootstrap tests upload) once. `zstd -dc --long=27` expands either.
- Captures hold unredacted I/O: `--capture` stores only scrubbed copies, and the corpus's pre-push hook refuses a capture holding this Mac's private values ([scrubbing](#scrub-captures-before-sharing-them)).

**The corpus**: `replays/<TestFile>/<testName>/`, each test's captures under the names they were recorded with.

- `<TestFile>` is the Swift file declaring the test class, `<testName>` the test method. A test's directory holds its app journal, the app's link to each helper it started (`link-<pid>-<n>.rpl.zst`; `link-<pid>-0.rpl.zst` is what makes a test replay), its helper captures (`helper-<pid>.rpl.zst`) and `collection.json` when the run had one.
- A test whose directory has no `link-*-0.rpl.zst` runs live (`DispatchTests/AppCase.swift` `journal`). The corpus an earlier helper recorded (content-keyed `<sha256>.rpl.zst` names, a helper wire version in each capture's header) is such a corpus: none of its tests replays, and this helper's capture tool refuses its captures ("invalid capture: an old capture", below).
- One app journal per test: a recording names its run's pids, seeds and temp paths, so every live re-run would look like a new variant. `store` skips a test that already has one.
- The corpus is a separate git repository kept at `replays/` (ignored here, not a submodule) whose path never changes: recordings name `/tmp/dt-journal/checkout/replays`. Without it `test/xcode.py` runs only `--live` and the Debug build skips its corpus check with a warning. Changed recordings (`--capture`, `capture prune`, a deleted test directory) are commits in that repository.

## Common tasks

Replaying every recording takes about 15 minutes, one class seconds. Run live only what you changed on purpose, record it, and replay the rest.

**Recording everything again is the last resort**, for when no recording can replay at all (a new wire version, below). After any change, yours or merged, replay the corpus first: the replays that fail are exactly what changed. Read each failure, then record again only those tests, and only once you know why each one changed. A fresh recording passes by construction, so recording everything hides exactly what the replay would have shown. When the recording format itself changes, or only the text of what the app sends, migrate the recordings ([Migrations](#migrations)) instead of recording them again.

**Prefer changes that touch few recordings.** A change to what many tests do (a startup request every test sends, a timer every test runs, common helper behavior) changes many recordings, each to be checked and recorded again, and recordings that passed are what tells us the rest still works. Look for a narrower change; when the wide one is needed, make it on its own, not mixed with other work. A change to helper behaviour that only one client needs goes behind a hello feature that client names (`topology.bound`, `memberships.append`): recorded hellos lack it, so every recording still replays.

- **I work on the app only.** Replay: `python3 test/xcode.py --suite exhaustive`, or one class: `python3 test/xcode.py DispatchTests/ChatTests`. Passing means the app still sends and asks exactly what was recorded, so the helper sees nothing new either. A replay that fails where you changed nothing: the app now does something else there ([Reading a failed app replay](#reading-a-failed-app-replay)). A test you changed on purpose, or a new test: delete its `replays/<TestFile>/<testName>/` (if any), then record it and replay that recording:

  ```sh
  python3 test/xcode.py --capture DispatchTests/ChatTests/testNew
  python3 test/xcode.py --replay DispatchTests/ChatTests/testNew
  ```

- **I work on the helper only.** Replay every helper capture on your helper (minutes; on Linux too; the Debug app build does the same and fails on any failure):

  ```sh
  "$HELPER" capture replay replays --completion required --output results/my-change
  ```

  Rust unit tests: `cd helper && cargo test --offline --features dispatch-helper/capture`. Passing means the helper answers every recorded request as before, so the app's recordings still hold. A capture that fails (`report.jsonl` names the record): the helper now does something else for that request. If that is the change you meant, the test that recorded it is stale: record that app test again (helper captures are only recorded through app tests, `--capture`). `"$HELPER" capture prune replays --dry-run` lists every helper capture that no longer replays.

- **I merged other changes.** Replay every recording on the merged code, app and helper. The failures list what the merged changes do differently; read each before recording it again. A failure in a test outside what the merge touched is a regression of the merge, not a stale recording.

- **I fix a bug.** Reproduce it from a recording first: a live failure recorded with `--capture` replays with `--replay` the same way every time ([a test that fails live sometimes](#a-test-that-fails-live-sometimes)). App fix: replay the test's class, then every app recording; the tests that now fail are exactly the ones whose recorded behavior the fix changed, so check each is the intended change and record those again. Helper fix: replay every helper capture; the failing captures name the tests to record again (live, `--capture`), then replay them in the app. Both: helper first, then record the affected tests and replay all app recordings.

- **I change the protocol** (the typed definitions in `helper/protocol/messages/api/<N>.json`, [its README](../helper/protocol/messages/README.md)). Earlier versions stay as they are: a change goes into the newest open version, which inherits the one before and only appends (fields with their defaults unless optional, enum values, flags, union variants, new objects); changed IDs, types or ordering are rejected, and `shipped_only_grows` (helper/protocol/codegen) compares the definitions with the landed tree's. The build regenerates the Rust and the Swift (`Api.swift`). Recordings made before an addition still replay: the replay check compares a recorded value with the actual one on the recording's fields only (`Schema::same`; a field appended since is not the recording's to compare). A capture whose recorded values a change does alter is recorded again.

  Two additions still touch many recordings. A record's layout comes from its field names (`encode.rs`), so a new field on a record nearly every capture holds (`State`) gives every frame a new layout and fails those captures: leave the field out while it has its default value (`State.shells` is written only when not empty) and test both layouts in `body.test.rs`. And a harness's registration order is its launch id and route section (`harness/<index>`): adding or removing a harness anywhere but last shifts the ones after it, and every helper recording fails (`unconsumed: harness/N …`) until recorded again.

- **I want to know the recordings are not stale** (rare): record everything again into a fresh corpus and replay it. Tests that fail the second command are stale in a way the first run did not reveal (UI timing it decided differently): read their failure.

  ```sh
  git -C replays rm -r -q .            # start empty; the corpus repository's history keeps the old one
  python3 test/xcode.py --capture --live --suite exhaustive
  python3 test/xcode.py --replay --suite exhaustive
  ```

- **I change what the app sends** (a setup script's text, a git argument, a default that decides what it lists): `ReplayMigrationTests` fails with the fingerprint to name. Add a migration ([Migrations](#migrations)): a rewrite where every recorded answer still holds, else a rerecord of the tests whose answers changed.
- **I want to check that a test's app and helper recordings belong together**: this helper's tool has no check for it ([The checks](#the-checks)).
- **I want to know the recordings hold no private data**: [scrubbing](#scrub-captures-before-sharing-them).
- **I write a test that replays and does not flake**: [Writing tests that replay](#writing-tests-that-replay). In short: all I/O and machine facts through `System`, waits through `TestSupport.eventually`, timers named, ids from `System.uuid()`, nothing left behind for the next test.

## Workflows

- **Run tests** (default): replay what `replays/` has, run the rest live. A test whose journal diverges fails: a missing recording means live, a wrong recording means failure. A test directory without a `link-*-0.rpl.zst` journal counts as missing.

  ```sh
  python3 test/xcode.py DispatchTests/ChatTests
  python3 test/xcode.py --live DispatchTests/ChatTests     # every test live, the corpus ignored
  ```

- **Record** live tests and add the passed ones to the corpus.

  ```sh
  python3 test/xcode.py --capture DispatchTests/ChatTests
  python3 test/xcode.py --capture --live DispatchTests/ChatTests   # record tests already in the corpus too
  ```

  Everything stays in `build/captures/` for debugging, failed tests included, laid out as the corpus: `<TestFile>/<testName>/` holds the test's app journal (`<uuid>.rpl.zst`), its local helper captures (`helper-<pid>-<start>.rpl.zst`) and a folder per SSH host with that host's. `cases.jsonl` has each test's start, end and outcome; `tests.json` each test class's file. The path is the same in every capture (test processes see it, and recordings hold it), so it names no run and `--capture` refuses a `build/captures` that holds an earlier capture: move that one away to keep it (and back to replay it). On an SSH host a test's helpers write into `~/.cache/dispatch-capture/<digest of its staging folder>/`, the same folder in every capture of that test; after the test its new files come over (a copied file is acknowledged there, never deleted). Files left by a capture whose collection failed come along with the next capture of that test, link to no journal, and make `store` refuse the test ("not linked"): capture it again.

  First `test/scrub.py` scrubs the run into `build/captures-scrubbed/` ([automatically](#automatic-scrub)); then `capture store` takes each passed test from there (`helper/captures/src/inspect/store.rs`): every capture of it must read completely (to its footer, or to the cut of a process killed while writing) and one must be its app journal (`link-*-0.rpl.zst`). Only then are its files copied into `replays/`, under the names they were recorded with. A test that does not pass these checks stays in staging and the run reports it.

- **Verify one run** by replaying only its recordings (nothing runs live): `python3 test/xcode.py --replay DispatchTests/ChatTests`. The capture's tests go to a scratch corpus under `build/app-replay/<id>/`, failed ones included (they reproduce their failure); a selected test without a journal there fails.

- **Building checks the helper against the corpus.** A Debug build, right after building the helper, replays every helper capture in `replays/` on it. Any failure fails the build and names the captures; the results stay in `build/helper-rust/replay-results-<pid>/`. Either the change broke the helper, or the recordings no longer apply (a deliberate protocol change): then drop them. A capture this tool cannot read (one of an earlier helper, with a wire version in its header) stops the whole replay at that file with "invalid capture: an old capture" and an empty report, so a `replays/` holding such a corpus fails every Debug build ("corpus replay printed nothing") until it is replaced by recordings of this helper. A build that changed neither the helper nor the corpus (a Swift edit) skips the replay: `build/helper-rust/replay-verified.json` holds the last pass, by helper version and corpus contents; delete it to replay anyway. A test VM gets the host's stamp with its helper build (`test/vm.py`), so it does not replay a corpus the host already checked on the same helper.

- **Changed a test?** Its recording describes the old test, so replay fails it as a different capture. Delete `replays/<TestFile>/<testName>/`; the next `--capture` run records it again. A test's steps (its waits) are told apart by their order alone: moving code leaves its recording valid, adding or removing a wait changes it. Each step also records its source line, for reports only; so does the continuation after it, which takes its recorded one by order too.

- **A fresh recording that fails its own replay** (passes live, fails replayed alone every time) caught an order replay does not reproduce: the app's reaction overtaken by a later input, or a hangup or write the app does only after work it did first in capture. Read the replaying helper's message first ([Reading a failed app replay](#reading-a-failed-app-replay)); if the failure is the same with the original and a scrubbed copy, record it again in its class: move its directory out of `replays/` (`capture store` skips a test already in the corpus), run `--capture DispatchTests/<Class>` (the class's other tests replay, this one runs live), then replay it alone a few times.

  A wait for idle must exclude independently starting UI work. Explicit paging/search fixtures set `automaticHistoryPrefetch = false` while driving their own requests; the paging case restores it for its boundary-load assertion. Otherwise a prefetch can start between the observed idle state and its recorded step, gating its response behind that same step.

- **The corpus may hold uncommitted recordings** (re-records waiting for their commit): pruning, deleting a test's directory, or a migration that retires tests can remove the only copy. Commit or copy the corpus first, and leave someone else's corpus alone unless they agreed. A Debug build or `test/xcode.py` run applies pending migrations to the checkout's `replays/` by itself; build in a worktree (no corpus) to test a helper change without touching it.
- **Drop recordings that no longer replay**, never silently. Every helper capture that fails on this helper is dropped; app journals are left for the app's replay to judge. The next `--capture` run records those tests again. A capture whose replay hangs (no end within 60 s, the same bound as the build's check) or has nothing to replay is listed as `keep` and stays: look at it. A capture `prune` cannot read (an earlier helper's) stops it before it drops anything, as it stops `replay`.

  ```sh
  "$HELPER" capture prune replays/ --dry-run
  "$HELPER" capture prune replays/
  ```

## The checks

- **Helper replay** (fast, Rust): each helper capture runs the current helper against its recording. The helper runs its real event loop; the replay answers each I/O request with the recorded result and fails on any request the recording does not have next (operation, arguments, full write buffers). `--completion required` also demands that the replay end the way the recording did (return status, handoff, signal) and consume the whole recording. Captures from macOS replay on Linux and the other way round: the recorded platform facts travel with them, and on replay nothing calls the system. A recorded failure keeps its errno as the recording system numbered it, and `file::recorded` makes it the same error on the other system (its text keeps the recording system's words and number): code compares a replayed error's number through `system::errno`, not `raw_os_error`, and copies an error with `system::copy`.
- **App replay** (slower, XCTest): the test runs against its recorded case, nothing running. The app sends its journal's rows as when recording (what it opens, sends and asks) to the replaying helper (the replay crate's `replay-peer`, named by `DISPATCH_REPLAY_PEER`), which answers each helper start from that start's recorded link: the helper's frames as recorded, and each row the app's world gave it (an answer, an input, a process's exit) at its recorded place (`system.row`), the app's echo of it holding back what the recording did after it. The app's frames between two of those may come in any order. An observation is answered as often as the app asks: the newest recorded answer before where the replay is (for a test's check, its next step; for the app, what it does next), never an older one than that asker got last; a value the app made (an identity) comes back in recorded order. A test's waits (`TestSupport.eventually`) continue where the recording's did: the step's recorded window holds back what the world did while that check ran (inputs of lifetimes opened before it; the check's own I/O comes) until the test steps, and a check that keeps failing on the settled state frees it in rounds (`system.advance`). Lifetimes open across a helper start are carried to the next one (`system.carry`). What a terminal's renderer hands back (the bytes typed into its pty) comes once the app typed them, so replay never types ahead of the test; its drawing and typing are never compared, focus reports are ignored. Work the recording never saw begin gets nothing: a wait never wakes, anything else fails to its caller as unrecorded. The rules are documented beside the code: `helper/replay/src/peer.rs` (the replaying helper) and `Dispatch/Helper/AppReplay.swift` (the app's side).
- **App <-> helper check**: this helper's capture tool has none (no `capture check`); `store` checks only that every capture reads and that the test has its app journal.

## Migrations

This tree has none. Its corpus is recorded by its own capture tool (`helper/captures`), not by upstream 0.1.9's trace writer, so 0.1.9's `capture migrate` and its `test/replay-migrations`
(rewrites of upstream's recordings: their Pi bridge is `helper/harnesses/pi/resources/bridge.js`, ours
`helper/bin/src/parts/chat/pi.js`) do not apply to it. A change to what recordings hold records the changed tests
again, as above. The moved helper has no migration command; the build verifies its captures directly without migrating them.

## The capture tool

`dispatch-helper capture <command>` exists only in a helper built with the `capture` feature (Debug builds: `build/helper-rust/bin/<platform>` and the app's bundled `dispatch-helper`). Its replays run `replay-worker` (and, for the iPhone's linked helpers, `replay-parent-worker`) from the same folder, one process per capture: the build script makes all three in one build, so the tool and the helper it checks are always one build. A helper built without the feature has no `capture` command and refuses to start with `DISPATCH_REPLAY`. Options (`--limit N`, `--output DIR`, `--dry-run`, ...) go anywhere after the command.

```sh
python3 scripts/build-ssh-helper.py --build-only   # with replays/ present it also runs the build's corpus check
HELPER="$PWD/build/helper-rust/bin/darwin-arm64"
```

A plain `cargo build --features dispatch-helper/capture` in `helper` makes the helper but not the workers, so its
`capture replay` and `prune` cannot run.

- **Read a capture.** `inspect` prints one line per record: its number (app replay messages name the same `record N`), milliseconds since the capture started, section, operation, what was asked, then `->` and what came back. Our own frames print decoded, one line per frame (`request 45 terminals.attach {size: ...}`, `notify 45 terminal.output {...}`, `cancel 45`), so `grep` finds a method together with its record; a frame split over several reads prints whole on the record where it completes, and a streamed reply prints its chunks and then the whole message. Other bytes print as text when UTF-8, as the value when they are one of our plain values, else hex. A capture without its footer is cut (its process ended mid-write or is still running). `diff` compares two captures (or two directories, paired by their records whatever their names) on what `inspect` decodes, text and bytes word by word, grouping the same change wherever it occurs; both sides must be of this helper's wire version.

  ```sh
  "$HELPER" capture inspect replays/ChatTests/testX/link-<pid>-0.rpl.zst --from 280 --limit 20   # around a replay message's record 290
  "$HELPER" capture diff old/helper-<pid>.rpl.zst new/helper-<pid>.rpl.zst   # or two directories of captures
  ```

- **Search** captures for literal, case-sensitive needles listed in a file, one per line: `"$HELPER" capture grep replays --needles tmp/review/needles.txt` ([scrubbing](#by-hand), step 4).
- **Replay helper captures**: `"$HELPER" capture replay replays --completion required --output results/replay-01`. Only helper (reactor) captures replay; app links are passed over. `report.jsonl` has one row per capture: `capture`, `status` (pass, fail, timeout, or skip: holds I/O replay cannot answer), `milliseconds`, the replay's `stderr` file and the start of it as `diagnostic`; a mismatch's details are in `<index>.mismatch` beside it. The command exits non-zero unless every capture passed, and stops at the first file it cannot read.
- **Store, prune, scrub**: `store STAGE REPLAYS [--failed]`, `prune REPLAYS [--dry-run]`, `grep PATH... --needles FILE` and `replace DIR OUT --needles FILE [--ips] [--dry-run]` ([scrubbing](#scrub-captures-before-sharing-them)). These, `inspect`, `diff` and `replay` are all its commands.

## Reading a failed app replay

- **Divergence** ("The replaying helper failed (exit status 1)"): the app did something else than the recording at that point. The replaying helper's own message, in the test's output (`replay-peer: <case>: record N (<clock> ns): expected <frame>, got <frame>`), names the recorded frame it expected, decoded, and what the app sent; `record N` is the link capture's record (`capture inspect` reads it).
- **Stall** ("app replay stalled: nothing came for 10 s while the app waited (waiting on: ...; not delivered: ...)"): the app waited on the replaying helper (a query, a step, an outcome, a lifetime it listens to) while idle (its main queue and the queues the journal feeds answered, no live work running) and nothing came; replay never waits for wall time. A query waits on its caller's thread, but the link and the journal run on queues of their own: a stall is never the app's tasks taking every thread. `waiting on` names those lifetimes, `not delivered` the rows the replaying helper gave that nothing listens to.
- **"made ids differently"**: a site made another number of ids than in the recording, so later ids from that site shift. Usually the symptom of an earlier divergence, not its cause.
- A replay that passes prints "App replay verified: <test>".

**Finding the cause.** Start at the first difference the failure names (for a helper capture, its `<index>.mismatch` beside `report.jsonl`) and read the recording around it (`inspect --from 280 --limit 40` for record 300). Then compare the old recording with a new one of the same test (`--capture` it live and find its file in `build/captures/<TestFile>/<testName>/`): `capture diff` groups the ids, pids and uuids that differ in every run. When the two were recorded with different wire versions (a merge changed the protocol), each side needs its own helper's `inspect`, and the numbers that differ in every run (record numbers, times, lifetimes, request ids, pids, uuids) are masked so only real differences remain:

```sh
norm() { "$1" capture inspect "$2" --limit 100000000 | sed -E 's/^[0-9]+ [0-9.]+ //; s#app/[0-9]+#app/L#g;
  s/(request|response|notify|cancel) [0-9]+/\1 N/g; s/[0-9A-Fa-f]{8}(-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}/UUID/g; s/[0-9]{4,}/N/g'; }
diff <(norm "$OLD_HELPER" old/<key>.rpl.zst) <(norm "$HELPER" new/<file>.rpl.zst) | head -100
```

- The first block that differs is usually the cause; the rest follows from it. Terminal bytes are split differently in every run: compare what a stream carried, not where reads split it. Compare the app's own log lines of both runs (the XCTest output of that test) too: they show which code path it took.
- Recordings of another wire version decode only with their own helper's tool: before a protocol change or a merge, copy `replays/` and the helper built from the old checkout (with `capture`) outside the checkout.
- **Stalls on `terminals.create` after a change to a terminal's environment** (`GHOSTTY_SHELL_FEATURES`, say): a helper terminal's variables are in that `out.wire` record, which a `rewrite` cannot reach. The tests that hold the old value are a `rerecord` (find them with `zstd -dc`).
- **Many stalls at once after a change to defaults**: a default font size, padding or row height changes every terminal's grid, and recordings hold pty sizes (`size not reached on lifetime N … recorded 146x44`). Those recordings are stale, not broken: record them again, and derive sizes in tests from the typography (`AppTypography().expanded(n)`), never hard-code them.
- **A stall that a fresh recording repeats** usually comes from a decision made on wall time or a delivery that capture spread out. Two found this way: an observation the app asks on its own (not a test's check) is answered with the last value recorded before the app's next unmade record, so a `System.date()` read after an I/O completes gets the next poll's time (stamp with the date read when the poll began); and replay delivers recorded reads in one burst, so main-queue coalescing that took them one by one live drops intermediate states (no coalescing while the state in between matters). Look for these before recording again. Log lines added to find them change nothing recorded, but shift timing: repeat each replay a few times.
- **Intended change**: delete the test's old recording and keep the new one (`--capture`, then `--replay` it once). **Not intended**: fix the code and replay the old recording again until it passes; no live run needed. **Many tests changed the same way** (one shared request, a renamed field): fix or accept that one cause first, then replay all again; most of the other failures go with it.

### A test that fails live sometimes

A test that fails only now and then is a race in the app or the test, often one users can hit too. A recording turns it into a repeatable failure: run with `--capture` (`build/captures/` keeps every test's journal and helper captures, failed ones included), then `python3 test/xcode.py --replay DispatchTests/Class/testName` replays the failed test from its own journal: the same inputs in the same order, so the same path and the same failure, every time. Find the difference against a passing recording of the same test as above. Then ask the app why: add log lines around the suspected decision, rebuild and replay the failed recording again. Log lines change nothing the app sends or asks, so the recording still applies, and the replay prints the reason in seconds instead of waiting for the race to happen again live. A fix that makes the app ask the outside world something new (another process query, another file read) gets "unknown" from an old recording: confirm it with live runs and record anew. Example: ssh typed in a terminal sometimes hung; replaying the failing recording showed the launch request was refused because the process probe took ssh's own forked ControlPersist master (same process group) for the user's ssh.

## Writing tests that replay

- **I/O goes through `System`** (`observe`, `act`, `run`, `sleep`, `pty`): whatever bypasses it is invisible to the journal and makes replay diverge.
- **Facts about the machine come from `System` too**: `home`, `temporary`, `checkout`, `bundle`, `executable`, `resources`, `environment(name)`, `inherited`, `path`, `machine` (the account's name, home, shell and quiet login, the machine's name and memory; `machine.launch` is what the terminal engine reads of the machine), `pid`, `uid` and `resolve(url)` (a link resolved is a disk read). While testing they name paths in the run's private root (`/tmp/dt-journal`: the test home, `tmp/`, and `checkout`, the runner's link to the checkout), the same on every Mac, so recordings replay from any checkout and account. `test/xcode.py` refuses to run when app, test or terminal engine sources read them directly (`ProcessInfo...environment`, `NSHomeDirectory()`, `temporaryDirectory`, `Bundle.main` paths, `NSUserName()`, `resolvingSymlinksInPath`, `#filePath` as a path, `gethostname`, `physicalMemory`, `processInfo.hostName`, `getpwuid`, `Machine.current`) outside `System.swift`, `AppReplay.swift` and the engine's standalone parts, and lists the lines. A fact read live where a recorded one meets it breaks replay on any other Mac, and after scrubbing on this one (the engine once compared the recorded OSC 7 host with the live `gethostname()`).
  - Configuration that exists only on the recording machine (the Linux host profile, the account name) is read through `System` (`read`, `exists`, `machine`). So is a bundled file whose content reaches what the app sends: the SSH helper's digest and size name its remote cache path in every bootstrap command, so they are observed (`payload`) and a rebuilt helper changes no recording. A test that names that cache path or compares its bytes asks the same observation (`BootstrapFixture.payload`), never the bundled file itself.
- **Wait with `TestSupport.eventually`** (or helpers built on it), never a bare sleep for I/O: its step is where replay continues the test.
  - Wait for everything the next action depends on, not only what the screen shows: a prompt sent before its chat's history arrived names no conversation, by timing.
  - A test's own I/O that is not recorded (an in-process pipe) has no order against recorded events (a replayed timer ends at once): wait for it with a step before what it races.
  - A wait does not end while the sidebar slides (`TestSupport.eventually` also checks no split's `sidebarAnimating`): the slide runs on wall time, so layout read or changed during it differs between runs.
  - What a wait's condition asks the outside world (a fixture's `tmux list-panes`, any query made while `System.polling`) is a read, answered with what capture saw as far as the app got, never by count: how often a test checks is wall time.
  - A task the app starts while a test's check runs inherits the check's task-locals (`System.polling`, `AppReplay.asking`), so replay would deliver its clocks and answers as the check's. App work that outlives the call starts through `HelperWorkspace.appTask`, which clears both.
  - A fixture that reads nothing and whose recording holds no waits (only teardown) cannot add an `eventually`, which would be a step the recording lacks. For a deferred main-queue or layout result there, use `TestSupport.poll` (bounded, records nothing) instead of a fixed sleep.
- **Work a test does live on purpose**, in replay too (real shells running the app's wrappers, Vision text recognition), runs inside `AppReplay.live`: the journal does not see it, and without it the watchdog calls the app idle while it runs (on a guest without a Neural Engine, each recognition pass takes most of a second, and a check reading the screen twice used to stall). A test runs a process to its end with `TestSupport.live` (inside `AppReplay.live`) and starts one beside it with `TestSupport.start`; one whose result the recording depends on is recorded instead (`System.run`, `System.Child`, `TestSupport.fixture`, so replay starts nothing). `test/xcode.py` refuses `.run()` or `.waitUntilExit()` in test sources outside TestSupport and lists the lines.
- **A fake standing in for recorded work** (`SSHStatisticsStoreTests.Provider`'s `sample`) takes its time through `System.sleep`, never `Task.sleep`: on wall time, identical timers take each other's recorded wakes.
- **Every `System.sleep` (and `SSHTimeout.run`) names its timer** (`System.sleep(for: interval, "poll")`): a recording knows it by file and name, so editing other lines of the file keeps the recordings that use it. In the app, a timer that bounds I/O (`SSHTimeout`) sleeps through `System.sleep`, so a replay times out exactly where its capture did, never on its own clock; a sleep the capture's caller cancelled ends in replay only when its caller cancels it.
- **A race the app decides** between its own work and what a helper reports (a queued attach whose tab may have moved on) is recorded where it is decided (`System.observe("bound", terminal)`): the app then sends what its capture sent. Values the app reads from its layout into a request are not decisions to record: a request's `size` is never compared (geometry follows drawing), and screen publications and resizes are acknowledged by replay itself. A request the recording lacks points at such an unrecorded decision.
- **An order the app waits for** so that identical requests go out alike (a chat setup's launches.list after its helper's discovery) must not wait for anything a stop waits for: a test's next case can start while the previous one still stops, and a helper made then discovers only after that stop (a deadlock, live too). Check such a change with a full run: a test run alone never starts during a stop.
- **Work must not depend on when SwiftUI renders**: a shown tab's terminal is created at the layout commit (`HelperWorkspace.present`), a terminal view attaches only to a host whose container is in a window, and a split keeps its divider share (resizes never re-derive it from rounded frames).
- **Ids come from `System.uuid()`**: replay makes the same ones per site.
- **A helper the test itself starts closes in `addTeardownBlock`**, which runs before TestSupport finishes the journal; in `tearDown()` it would run after, and the journal ends with "unfinished app lifetimes".
- **End helpers by closing their stdin** (EOF). A stdio helper still running when the app's grace ends gets SIGTERM and finishes its capture before it exits; SIGKILL loses the rows it had not written yet. At EOF a stdio helper also ends the control streams its client fed, so a tmux command waiting on one fails instead of keeping the helper alive.
- **No state crosses cases**: each journal replays alone. Every case starts from the same app state: `TestSupport.isolate` empties the process-wide caches that decide what the app asks its helpers (the host backend cache, the chat's launches and integration facts), and `TestSupport.launches` turns every integration off (off, not "nothing turned off": installed hooks stay in the test account between cases). A case that tests an integration turns it on itself (`TestSupport.integrations`); what it leaves on is turned off at its end, after any runtime stop the case began has ended. The app is active in every case. Every case ends with the same teardown whether it replays, records or runs live: the app runtime stops and its shutdown work (launch mailboxes, SSH masters, helpers) finishes inside the case, never in the next one's journal. Fixture code that does real file work in replay (copying helper resources into a test server's root) must not rely on its recorded cleanup: the next replay of the same recording finds the leftovers. TestState reports any other change a case leaves behind.

## Scrub captures before sharing them

### Automatic scrub

Every recording reaches the corpus through `test/xcode.py --capture`, and that stores it through `test/scrub.py`: nothing recorded on this Mac goes into `replays/` unscrubbed.

- **Needles.** `test/leak.py` lists what a run may record about this Mac and its SSH test hosts (below). Values that change by themselves are needles with no decision: machine, boot and kernel ids, network addresses, time zones, key fingerprints, the SSH agent socket, login banner times. Every other value (accounts, host names, names, paths, git identity) takes one decision, kept in this Mac's private policy file `~/.config/dispatch/replay-scrub.txt` (or `DISPATCH_SCRUB_POLICY`), never in a checkout: `needle<TAB>stand-in` of the same byte length or a bare `needle` (masked) for a private value, `#public<TAB>value` for a public one. Choose stand-ins as below (step 3); the corpus uses `test.local` for this Mac.
- **Fail closed.** A value with no decision, an SSH test host `leak.py` could not reach, or a credential-like variable (`TOKEN`, `SECRET`, `PASSWORD`, `API_KEY`, ...) in a recorded environment stops the store; the run's tests stay in `build/captures/`. Decide in the policy, then `python3 test/scrub.py store build/captures replays`.
- **Then** `capture replace` with those needles (it replays every helper capture before and after), a plain search of the output for every needle, and `capture store`. App journals get the same substitutions: replay their tests before pushing.
- **The recording shell's environment is recorded.** Agents in SSH and agent tests record what they inherit, so `--capture` from an agent's shell records its session variables (Claude Code's `CLAUDE_*`, including a live messaging token) and `SSH_AUTH_SOCK`, and the store stops on them. Start captures with those unset: `env $(env | cut -d= -f1 | grep -E '^(CLAUDE|SSH_AUTH_SOCK$)' | sed 's/^/-u /') caffeinate -d -i python3 test/xcode.py --capture …`. After a stopped store, delete `build/captures` (it holds the values).
- **Paths of another checkout.** A worktree's path appears in the test host's `DYLD_*` and `__XCODE_BUILT_PRODUCTS_DIR_PATHS` and in process executables: name the full path and each non-generic component. Claude Code's project folder is the cwd with `/` written `-`, so give a path a stand-in that encodes the same way (a bare full-path needle masks the two forms differently and breaks Claude's recordings).
- **Recorded in the test VMs** (`python3 test/vm.py test --capture …`; nothing is stored in the guest): store each run's `build/vm-tests/<run>/build/captures` with `python3 test/scrub.py store <captures> replays --vm`. This Mac's needles still apply (its paths and addresses reach the guests' recordings); the guests' own values are Tart's defaults (account `admin`, "Managed's Virtual Machine", random ids). `--vm` keeps "Last login" banner times as recorded: they are the VMs' login times, and a terminal's state record holds its screen in a form `capture replace` cannot rewrite, so a replaced banner on a screen the helper reported fails the scrubbed copy's replay ("whole app state ends otherwise … pty.state").
- **Two login sessions** (a desktop one and an SSH one) give two launchd socket folders; each needs a replacement of its own (`capture replace` refuses two needles with one value: "its value is a needle or another value"), and `leak.py` gives them that.
- **Short needles match binary.** A 3-byte needle (a time zone such as `CET`) can match integers inside records (an `mtime_ns`); when the scrub breaks such a capture, record that test again.
- **Before a push.** `python3 test/scrub.py hook` installs a pre-push hook in `replays/` (and this checkout) that searches every capture a push adds for this Mac's needles, and refuses the push if one holds any. `python3 test/scrub.py check [PATH...]` searches the whole corpus (about a minute); `python3 test/scrub.py tests replays Class/test...` scrubs tests already in the corpus, in place.

### By hand

Keep the original captures private. Find the private values yourself and name them as needles; `capture replace` rewrites exactly those, then checks that the helper still replays. There is no allowlist or denylist: agent output is arbitrary user and model text, a list of public words never ends and goes stale, a list of private words misses the next account, host or path, and masking blindly changes what parsers see. Only IPv4 addresses are found by their shape (`--ips`). Process lists are no exception: this helper's `replace` changes only the needles, so a statistics process list keeps every name it recorded; name private process names as needles. Captures come from real runs: never edit recorded I/O to make a check pass. A passing replay proves behavior for this helper and these captures, not that every private value was found.

1. **Build the helper with the `capture` feature** ([the capture tool](#the-capture-tool)) and work in git-ignored `tmp/review/` (`umask 077; mkdir -p tmp/review`). Replay with the current helper first: a capture replays on the latest helper or is dropped (`capture prune`). Put every related capture (local and SSH helpers, app journals of the same case) in one input directory, copied, not linked (a symbolic link among the paths is an error): one invocation gives every file the same substitutions.

2. **List what a run may record**: `test/leak.py --suite full > tmp/review/needles.txt` (the same arguments as `test/run.sh`; the tests read their hosts from the checkout's profiles, so every profile is included whatever the selection). For this Mac and every SSH test host it prints account and full name, home and temporary directories, host names, machine/boot/hardware ids, network addresses, SSH host key fingerprints, git identity, the time zone (with a random real zone of the same byte length as its value, and a warning below 10 zones of that length; a zone no other shares its length with is handled by hand; UTC gives none), their parts (path components, host name labels), each machine's prompts (`account@host`), its shell startup files linked elsewhere, what `ssh -G` resolves per profile, and this Mac's login session's launchd agent socket folder. After the recording, `test/leak.py … --captures build/captures` adds each login time the banners show ("Last login: Fri Oct 16 14:44:47 on ttys007"), with a distinct same-shape time on 1 January 1970 as its value. A host it cannot reach is printed as `NOT REACHED`: its values are missing, not absent. Process lists are printed as `#` comments: copy their private parts as needles. Environments are not printed (they can hold credentials): `capture grep` lists the helper's. Recordings made before the runner handed tests UTC and `en_US.UTF-8` hold the account's own locale (its languages, its region, its terminal's `LC_TERMINAL`): name those values, with same-length values. Delete the public values the draft holds (`Users`, `home`, `tmp`, `com`): a short or common needle changes public syntax and fails the replay check.

3. **The needles file**: one needle per line, a literal (no patterns), searched everywhere, inside larger names and paths too; at one position the longest needle wins. A needle holding `/` is also found as JSON escapes it (`\/`, as Foundation's `JSONEncoder` writes paths) and gets its replacement escaped the same way, so a path in a JSON file a launcher wrote stays equal to the same path read plainly (the app compares the two: SSH consent's origin executable). Lines starting with `#` are comments. `needle<TAB>value` replaces the needle by that value, which must have the needle's **byte length**: lengths around a value are recorded too (wire frame and value lengths, sizes, terminal columns), so another length breaks every frame it is in. `needle<TAB>needle` keeps a value `--ips` or `--uuids` would replace. Without a value the needle gets a mask of the same length and shape: each letter and digit is replaced by another of its kind (case kept), other characters stay, a UUID or IPv4 address gets a random one of its kind, from a fixed pseudo-random stream per needle position, so the same file always gives the same output and a replacement never equals a needle or another replacement. A mask keeps the needle's shape (`robin07` gives five letters and two digits; a host name keeps the lengths of its labels), and a guessed value can be checked against that shape: choose the replacement yourself (`needle<TAB>value`) wherever the shape says something (names, host names, accounts), and take the mask only where it says nothing.

4. **Search**: `"$HELPER" capture grep replays --needles tmp/review/needles.txt > tmp/review/found.txt` (literal, case
   sensitive). Each capture is decoded as `inspect` decodes it and searched there, in its path and in every record's
   raw section, operation, arguments and output. The output, in order:
   - **The helper's environment**: every variable the helpers recorded at startup and its distinct values. Recorded
     whole, before any scrub; no needle finds a credential nobody listed. Read every value: private ones are needles.
   - **Needle matches**: one line per capture and needle found in it, with the decoded fields that hold it. Lists stop
     at `--limit` (default 500; `--from N` pages). The output contains the private values: never attach it.
   - A record or file it cannot decode is listed on stderr and the command fails ("privacy review is incomplete").

5. **Replace and verify in one command.** The output must be a new directory:

   ```sh
   "$HELPER" capture replace replays tmp/review/attempt-1 --needles tmp/review/needles.txt --ips
   ```

   - `--ips` adds every IPv4 address found in the captures (records and paths) as a needle without a value, so it gets
     a mask of its kind (an address stays an address); the needles file wins for an address it names, and
     `value<TAB>value` keeps one (a 4-part version looks like an address).
   - A needle without a value gets a replacement drawn from a stream seeded by the needle's place in the list, never
     from its value, of the same length and kinds (a UUID or IPv4 needle stays one); a needle too short for a distinct
     replacement is refused. The same needles file gives the same output, in `grep` and `replace` alike.
   - Every original is read through first; then every rewritten capture is checked to read before anything is written.
     `--dry-run` stops there. Files keep their relative paths, with needles replaced in the path too, as new private
     files; a symbolic link among the paths is an error.
   - Then the helper (reactor) captures replay as recorded (`tmp/review/attempt-1.replay-original/`) and as rewritten
     (`.replay-candidate/`): any that does not replay is printed `NOT REPLAYING` and the command fails, as it does when
     the count of replayed captures differs.
   - App journals get the same substitutions, but only their app tests can replay them: run those tests (on the Mac)
     before relying on them.

6. **Check with plain tools too.** Captures are zstd around our binary records, with no hex or base64 layer of ours, so `zstd` and `grep` see every literal needle but those cut, wrapped or inside the encodings above (which `capture grep` sees):

   ```sh
   grep -v -e '^#' -e '^$' tmp/review/needles.txt | cut -f1 > tmp/review/plain.txt
   find replays -name '*.rpl.zst' -exec zstd -dcq --long=27 {} + | LC_ALL=C grep -aoFf tmp/review/plain.txt | sort | uniq -c
   ```

   Before the scrub it counts each needle; after it, it must print nothing (but the values kept with `value<TAB>value`).

7. **Review the candidate again before publishing.** A zero exit means replay succeeded, not that the files are private. `grep` the candidate for the needles, the broader shapes (`/Users/`, `/home/`, `@`) and its encoded texts again, and read terminal output and user/model text. Replay reports and logs beside the output name original paths: keep them private, and attach only the reviewed candidate captures.

**If verification fails, keep the evidence and find out why.** Never skip the check or drop a capture. If an original fails, the helper or the capture does not match: replay with the run's own helper first. If only the candidate fails, the needle changed syntax, a relation the helper or app derives (lengths, a hash of built-up text, parsed numbers, case changes, sorting), or a value that also sits in another program's encoding the helper decodes (`grep` warns of it): inspect the original at the record the replay names, pick a narrower private component and start again from the original. If a value cannot be replaced without changing behavior, capture the scenario again with a non-private account or path.
