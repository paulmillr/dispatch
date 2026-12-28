# Capture and replay

A test with a recording in `replays/` replays it: no helper, SSH, agent or real time. A test without one runs live,
and the passed live runs can be recorded into `replays/`. Release builds hold no capture or replay code (Swift
`DEBUG`, Rust `capture` feature).

**What is recorded.** One folder per test, `replays/<TestFile>/<testName>/` (`<TestFile>` is the Swift file declaring
the class; the iPhone's are under `replays/ios/`, [ios](ios.md)):

- `link-<pid>-<n>.rpl.zst`: the app's link to each helper it started, bytes both ways. The app sends its own I/O over
  that link too (the **app journal**: commands it runs, files it reads and writes, what it observes, ids it makes, the
  test's steps). `link-<pid>-0` is what makes a test replay.
- `reactor-<pid>-<n>.rpl.zst`: a **helper capture**, one helper's inputs, outputs and own I/O. `frontend-…` and
  `udp-…` hold its pane logins and UDP links. Helpers on SSH hosts write theirs there, and the test collects them when
  it ends.
- Names are made as [helper/captures](../helper/captures/README.md) describes. Files are zstd; the corpus keeps them
  at level 9 with `--long=27` (`Vendor/Zstd/PROVENANCE.md`), so expand one with `zstd -dc --long=27`.

**The corpus** is a separate git repository at `replays/`, ignored here. Its path never changes: recordings name
`/tmp/dt-journal/checkout/replays`. Its origin is public. Without it, `test/xcode.py` runs only with `--live`, and the
Debug build warns and skips its check.

- Captures hold unredacted I/O. `--capture` stores only scrubbed copies, and the pre-push hook refuses a capture with
  this Mac's private values ([scrubbing](#scrub-captures-before-sharing-them)).
- One recording per test: every live run differs in pids, seeds and paths, so `store` skips a test that has one.
- `Corpus.alwaysLive` (`DispatchTests/AppCase.swift`) lists tests that never replay, most because their recordings did
  not.

## Common tasks

Replaying everything takes about 15 minutes, one class seconds. Run live only what you changed on purpose, record it,
and replay the rest.

**Recording everything again is the last resort.** After any change, yours or merged, replay first: the failures are
exactly what changed. Read each one, then record again only those tests, once you know why each changed. A fresh
recording passes by construction, so recording everything hides what the replay would have shown.

**Prefer changes that touch few recordings.** A change to what many tests do (a startup request, a common helper
answer) makes many recordings stale, each to be checked and recorded again. Look for a narrower one; make a wide one
on its own. Helper behaviour only one client needs goes behind a feature that client names in `mux.open`
(`topology.bound`): recorded opens lack it, so every recording still replays.

The text of Pi's extension is an input too: an install keeps it in its recording (`install_worker.rs` `script`), so an
edit to `pi.js` leaves the helper's recordings valid. Ones from before that replay with `pi.recorded.js`. The app tests
that read `pi.js` themselves (`SSHLinuxPiIntegrationTests` uploads it, `SSHPiIntegrationTests` compares it) are recorded
again.

Recordings from helpers that registered herdr's typed launch replay with the shell startup files they had
(`RECORDED` in `helper/bin/src/assemble.rs`, capture builds only). It can go once none is left.

- **I work on the app only.** Replay `python3 test/xcode.py --suite exhaustive`, or one class
  (`python3 test/xcode.py DispatchTests/ChatTests`). Passing means the app still sends and asks what was recorded. A
  test you changed on purpose, or a new one: delete its folder in `replays/`, if any, then record it and replay that
  recording.

  ```sh
  python3 test/xcode.py --capture DispatchTests/ChatTests/testNew
  python3 test/xcode.py --replay DispatchTests/ChatTests/testNew
  ```

- **I work on the helper only.** Replay every helper capture (minutes, on Linux too; the Debug build does the same):

  ```sh
  "$HELPER" capture replay replays --completion required --output results/my-change
  cd helper && cargo test --offline --features dispatch-helper/capture
  ```

  A failing capture means the helper now does something else for that request (`report.jsonl` names the record). If
  you meant it, record that app test again: helper captures come only from app tests.
- **I merged other changes.** Replay everything on the merged code. A failure outside what the merge touched is a
  regression, not a stale recording.
- **I fix a bug.** Reproduce it from a recording first ([below](#a-test-that-fails-live-sometimes)). After the fix,
  replay the class, then everything: the tests that now fail are the ones the fix changed. Check each, then record it
  again. For a fix on both sides, do the helper first.
- **I change the protocol.** Add to the newest definitions file, or to a new complete one when a release has shipped
  that ([its README](../helper/protocol/messages/README.md#extending-the-api)). Recordings made before an
  addition still replay: values compare on the recording's fields only (`Schema::same`). A capture whose recorded
  values change is recorded again.
- **I want to know that no recording is stale** (rare): record everything into an emptied corpus, then replay it.
  Whatever fails the second command was stale in a way the first run did not show.

  ```sh
  git -C replays rm -r -q -- . ':!ios'     # ios/ is the iPhone's; the repository's history keeps the old recordings
  python3 test/xcode.py --capture --live --suite exhaustive
  python3 test/xcode.py --replay --suite exhaustive
  ```

## Workflows

- **Run** (default): `python3 test/xcode.py DispatchTests/ChatTests` replays what has a recording and runs the rest
  live. A replay that differs from its recording fails. `--live` ignores the corpus.
- **Record**: `--capture` records the tests that run live and stores the passed ones; with `--live` it records tests
  that have a recording too, which `store` then skips unless their folder is gone.
  - Everything stays in `build/captures/`, failed tests included, laid out as the corpus, with `cases.jsonl` (each
    test's start, end and outcome) and `tests.json` (each class's file). The path is part of the recordings, so it is
    fixed, and `--capture` refuses a `build/captures` that holds an earlier run: move that away first.
  - `test/scrub.py` scrubs the run into `build/captures-scrubbed/`, then `capture store` copies in each passed test
    whose captures all read and which has a `link-*-0.rpl.zst`. The run lists what it left out.
  - On an SSH host a test's helpers write into `~/.cache/dispatch-capture/<digest of its staging folder>/`, the same
    folder in every run. Files are copied, never deleted there.
  - `python3 test/scrub.py store build/captures replays --replace` puts a run's recordings in place of the ones in the
    corpus; a case that cannot be stored keeps its old one.
- **Verify one run**: `--replay` replays only `build/captures`, from a scratch corpus in `build/app-replay/<id>/`,
  failed tests included; they reproduce their failure.
- **Building checks the helper against the corpus.** A Debug build replays every helper capture in `replays/` on the
  helper it built (about 80 s) and fails on any failure; results stay in `build/helper-rust/replay-results-<pid>/`.
  Either the change broke the helper, or the recording no longer applies.
  - It skips when neither the helper nor the corpus changed since the last pass
    (`build/helper-rust/replay-verified.json`; delete it to replay anyway). With the same helper, it replays only new
    or changed test folders, up to 300 of them.
  - Changed is judged by size, times and inode, so copy recordings, never hard-link them: a new link changes the
    ctime.
  - A capture the tool cannot read stops the whole replay at that file.
- **Changed a test?** Its recording describes the old test. Delete its folder and record it again. A test's steps (its
  waits) are told apart by order: moving code keeps the recording valid, adding or removing a wait does not.
- **A fresh recording that fails its own replay every time** caught an order replay does not reproduce. Read the
  message ([below](#reading-a-failed-app-replay)), then record it again with its class: move its folder out of
  `replays/`, run `--capture DispatchTests/<Class>` (the others replay), and replay it alone a few times. A wait for
  idle must exclude work the app starts by itself: paging and search tests turn `automaticHistoryPrefetch` off while
  they drive their own requests.
- **The corpus may hold uncommitted recordings**, waiting for their commit. Pruning or deleting a folder can remove
  the only copy: commit or copy the corpus first, and leave someone else's alone unless they agreed. A worktree has no
  corpus, so it is safe for trying a helper change.
- **Drop recordings that no longer replay**: `"$HELPER" capture prune replays/ --dry-run`, then without `--dry-run`.
  It drops every helper capture that fails. One that hangs (60 s) or that replay cannot answer is listed as `keep`:
  look at it. App journals are left for the app's replay to judge.

## The checks

- **Helper replay** (Rust, fast): the current helper runs its real event loop on the recorded input. Each I/O request
  gets the recorded result; a request the recording does not have next, or different output, fails. The replay must
  consume the whole recording and end as it did. Captures from macOS replay on Linux and the other way round. A
  recorded failure keeps its errno as the recording system numbered it, so code compares a replayed error's number
  through `errno` (`helper/bin/src/value.rs`), not `raw_os_error`.
- **App replay** (XCTest, slower): the app runs against `replay-peer`, which answers each helper start from that
  start's recorded link. The rules are documented at the top of `helper/replay/src/peer.rs` and in
  `Dispatch/Helper/AppReplay.swift`. In short:
  - The app's frames between two recorded helper frames may come in any order. The helper's frames after an action
    wait for it.
  - **State** (a show, a resize) counts by its last value. A resize or show the app leaves out holds nothing back; a
    focus does, until the app sent it or something recorded later.
  - **An observation** is answered as often as the app asks, with the newest recorded answer before where the replay
    is, never an older one than that asker got last. An id or other value the app makes comes back in recorded order.
  - **A test's step** (`TestSupport.eventually`) holds back what the recording did after it. What the world did while
    the recorded check ran is held until the test steps; a check that keeps failing on the settled state frees it in
    rounds. `test.resumed` marks where the test's code went on, so a notification recorded after that is handled after
    that code too. A check names the last call each link admitted: one that arrives before that call waits for it.
  - **A relaunch inside a test** moves the case's rows to a helper of their own (`AppReplay.handoff`); the test's
    steps and its teardown then go to the new runtime's helper as well.
  - A program's typed bytes come back once the app typed them. Drawing and typing are not compared, and focus reports
    are ignored.
  - Work the recording never saw begin gets nothing, or fails to its caller as unrecorded. Ending a route or the link
    with a recorded action unsent fails the replay. Subscriptions, closes, `chat.launches`, `stats.get` and
    `local.links` may race the teardown; each one passed over is logged (`replay-peer relaxed: …`).
- Nothing checks that a test's app and helper captures belong together.

## Migrations

There are none, and the capture tool has no `migrate` command: when recordings change, record the affected tests
again. `test/xcode.py` still looks for the folder `test/replay-migrations` before a normal run (not `--live` or
`--replay`). It is not in the tree, so nothing happens. If it existed while the corpus holds captures, the runner
would call `dispatch-helper capture migrate`, which fails as an unknown command, and stop the run.
`scripts/build-ssh-helper.py` only counts that folder's contents among the inputs of its corpus check.

## The capture tool

`dispatch-helper capture <command>` exists only in a helper built with the `capture` feature (Debug builds:
`build/helper-rust/bin/<platform>` and the app's bundled `dispatch-helper`). It runs its replays in `replay-worker`
from the same folder, one process per capture. A plain `cargo build --features dispatch-helper/capture` makes no
worker, so its `replay`, `prune` and `replace` cannot run; use the build script:

```sh
python3 scripts/build-ssh-helper.py --build-only   # with replays/ present it also runs the build's corpus check
HELPER="$PWD/build/helper-rust/bin/darwin-arm64"
"$HELPER" capture inspect replays/ChatTests/testX/link-<pid>-0.rpl.zst --from 280 --limit 20   # around record 290
"$HELPER" capture diff old/reactor-<pid>-0.rpl.zst new/reactor-<pid>-0.rpl.zst                  # or two folders
"$HELPER" capture grep replays --needles tmp/review/needles.txt
"$HELPER" capture replay replays --completion required --output results/replay-01
```

- `inspect` prints one line per record: nanoseconds since the capture started, direction, stream, route, call, command
  and the decoded value. Lines carry no number; `--from N` starts at record N, the number replay messages name.
- `diff` compares two captures, or two folders, on what `inspect` decodes and groups equal changes. It exits non-zero
  when they differ.
- `replay` runs helper captures only and passes over app links. `report.jsonl` has a row per capture: `status` (pass,
  fail, timeout, or skip for I/O replay cannot answer), its `stderr` file and the start of it. A mismatch's details
  are in `<index>.mismatch` beside it. The command exits non-zero unless every capture passed.
- `store`, `prune`, `grep` and `replace` are described above and [below](#by-hand). An unknown command prints them
  all.

## Reading a failed app replay

- **Divergence**: the app did something else than the recording. The replaying helper says so in the test's output
  (`replay-peer: <case>: record N (<clock> ns): expected <frame>, got <frame>`), and `inspect` shows that record.
- **Stall** (`stalled: the app waits for the answer to call …`): the app waited 10 s for an answer that the recording
  has only after something the app did not do. The message lists what the replay still expects.
- The test then reports `App replay failed (…)`. A replay that passes prints `App replay verified: <test>`.

**Finding the cause.** Read the recording around the first difference. Then record the same test live and compare
(`capture diff`, or the files in `build/captures/<TestFile>/<testName>/`). The first block that differs is usually the
cause; the rest follows. Terminal bytes split differently in every run, so compare what a stream carried, not where
reads split it. Compare the app's own log lines of both runs too.

- **Many stalls after a change to defaults**: a font size, padding or row height changes every terminal's grid, and
  recordings hold pty sizes. Those recordings are stale: record them again. Derive sizes in tests from the typography
  (`AppTypography().expanded(n)`), never hard-code them.
- **A stall that a fresh recording repeats** usually comes from a decision made on wall time, or from an order the app
  does not guarantee. Replay delivers in one burst what came spread out live. Look for these in the app before
  recording again:
  - a date read after an I/O completes gets the next poll's time: read it when the poll begins;
  - coalescing on the main queue drops intermediate states that came one by one live: do not coalesce while a state in
    between matters;
  - two answers may come in either order: a cancelled call and its reply, a route's end and the teardown that moves
    its tabs, a reopen while the last open is still in flight. The outcome must not depend on which is handled first;
    wait for the earlier one (`ChatLink.reopen` does).
- **Intended change**: delete the old recording, keep the new one. **Not intended**: fix the code and replay the old
  recording until it passes. **Many tests changed the same way**: fix or accept that one cause first, then replay all
  again.
- Log lines change nothing recorded but shift timing: repeat each replay a few times.

### A test that fails live sometimes

Such a test is a race in the app or the test, often one users can hit. Run it with `--capture`; `build/captures/`
keeps failed tests as well. Then `python3 test/xcode.py --replay DispatchTests/Class/testName` repeats the failure
every time from the same inputs. Compare with a passing recording, add log lines around the suspected decision and
replay again: the replay prints the reason in seconds. A fix that makes the app ask something new gets no answer from
an old recording: confirm it live and record anew.

## Writing tests that replay

- **I/O goes through `System`** (`observe`, `act`, `run`, `Child`, `read`, `write`). What bypasses it is not in the
  journal, and replay diverges.
- **Facts about the machine come from `System` too**: `home`, `temporary`, `checkout`, `bundle`, `executable`,
  `resources`, `environment(name)`, `inherited`, `path`, `machine`, `date`, `pid`, `uid` and `resolve(url)` (resolving
  a link reads the disk). While testing they name the run's private root (`/tmp/dt-journal`: the test home, `tmp/`,
  and `checkout`, a link to the checkout), the same on every Mac. `test/xcode.py` refuses to run when app, test or
  terminal engine sources read them directly, and lists the lines.
  - Configuration that exists only on the recording machine (the Linux host profile, the account name) is read through
    `System`.
- **A test's files go through `System`**: replay creates nothing a recorded call created, so a direct `FileManager`
  write, read or attribute change on it fails there ("doesn't exist"). Changes to a recorded fixture's files are
  fixture steps (`TestSupport.fixture`), never `AppReplay.live`, which runs in replay too. `System.modified` records
  the path only, since a date read again would make a new input.
- **A test does in replay what it did in capture**: no `AppReplay.replaying` branch around recorded I/O or a wait.
- **Work a test does live on purpose**, in replay too (real shells, Vision text recognition, anything measured on wall
  time), runs inside `AppReplay.live`. A process runs to its end with `TestSupport.live` and beside the test with
  `TestSupport.start`; one whose result the recording depends on is recorded instead (`System.run`, `System.Child`,
  `TestSupport.fixture`). `test/xcode.py` refuses `.run()` and `.waitUntilExit()` in test sources outside TestSupport.
  Code that skips itself during a replay (`AppReplay.replayed`: the clipboard sweep) is tested as live work.
- **A test's terminals live in the test home**: HOME, ZDOTDIR and the agent homes are the run's (`Home.isolate`), and
  a new tab's login shell starts without login(1) (`logs_in` in the helper, `System.Machine.launch` in the app). A
  fixture's agent home goes in the test's folders too: a test's helper refuses to write anywhere else
  (`process::contained`).
- **Wait with `TestSupport.eventually`** or helpers built on it, never a bare sleep for I/O: its step is where replay
  continues the test.
  - Wait for everything the next action depends on, not only what the screen shows. A prompt sent before its chat's
    history arrived names no conversation, by timing.
  - Wait for Chat's integration work where an agent just started with hooks (`await chat.integrationChanges?.value`;
    `SSHChatTestSupport.trustHooks(integrations:)`): its hooks are installed and its chat reopened after it starts.
  - **A check reads what the app has.** A pane draws a state at the next frame, so a check between them would see the
    older one. Reading a pane's text draws a pending state first (`PaneBackend.drawPending`).
  - A test's own I/O that is not recorded (an in-process pipe) has no order against recorded events: wait for it with
    a step before what it races.
  - A wait does not end while the sidebar slides or a move waits for its server (`TestSupport.settled`): layout read
    then would differ between runs.
  - What a wait's condition asks the outside world is a read (`System.polling`), answered with what capture saw so
    far, never by count: how often a test checks is wall time.
  - A fixture that reads nothing and whose recording holds no waits cannot add an `eventually`, which would be a step
    the recording lacks. Use `TestSupport.poll` there (bounded, records nothing), not a fixed sleep.
- **Timers are not recorded.** `System.sleep` and `TestSupport.pause` run on wall time in replay as live, so work a
  timer drives that records nothing is ordered against the test by that time alone. Give each `System.sleep` a name
  that says what waits.
- **A race the app decides** between its own work and what a helper reports must not change what the app sends, or
  replay cannot follow it. A request the recording lacks points at such a decision. Sizes, shows and publications are
  state and need no care.
- **An order the app waits for** must not wait for anything a stop waits for: a test's next case can start while the
  previous one still stops, and the two then wait for each other, live too. Check such a change with a full run; a
  test alone never starts during a stop.
- **Work must not depend on when SwiftUI renders**: a shown tab's terminal is created at the layout commit
  (`HelperWorkspace.present`), a terminal view attaches only to a host whose container is in a window, and a split
  keeps its divider share instead of deriving it from rounded frames.
- **Ids come from `System.uuid()`**: replay makes the same ones per site.
- **A helper the test itself starts closes in `addTeardownBlock`**, which runs before the journal ends; `tearDown()`
  runs after it. End it by closing its standard input: it then finishes its capture before it exits, while SIGKILL
  loses the rows it had not written yet.
- **No state crosses cases**: each recording replays alone. `TestSupport.isolate` starts every case with empty host
  and chat caches, every agent integration off (installed hooks stay in the test account between cases), the pointer
  parked and the app active. A case that tests an integration turns it on itself (`TestSupport.integrations`), and it
  is turned off at its end. Every case ends with the same teardown, so its shutdown work never lands in the next one's
  journal. TestState reports any other change a case leaves behind. Fixture code that does real file work in replay
  must not rely on its recorded cleanup.

## Scrub captures before sharing them

### Automatic scrub

`test/xcode.py --capture` stores through `test/scrub.py`: nothing recorded on this Mac goes into `replays/`
unscrubbed.

- **Needles.** `test/leak.py` lists what a run may record about this Mac and its SSH test hosts. Values that change by
  themselves are needles with no decision: machine, boot and kernel ids, network addresses, time zones, key
  fingerprints, the SSH agent socket, login banner times. Every other value (accounts, host names, names, paths, git
  identity) takes one decision, kept in this Mac's private policy file `~/.config/dispatch/replay-scrub.txt` (or
  `DISPATCH_SCRUB_POLICY`), never in a checkout: `needle<TAB>stand-in` of the same byte length or a bare `needle`
  (masked) for a private value, `#public<TAB>value` for a public one. Choose stand-ins as in step 3 below; the corpus
  uses `test.local` for this Mac.
- **Fail closed.** A value with no decision, an SSH test host `leak.py` could not reach, or a credential-like variable
  (`TOKEN`, `SECRET`, `PASSWORD`, `API_KEY`, …) in a recorded environment stops the store; the run stays in
  `build/captures/`. Decide in the policy, then `python3 test/scrub.py store build/captures replays`.
- **Then** `capture replace` with those needles, which replays every helper capture before and after, a plain search
  of the output for every needle, and `capture store`. A case whose helper captures do not replay, as recorded or as
  rewritten, is left out ("not scrubbed"); what `capture replace` said is in `build/scrub-failures/<case>.log`,
  private like the captures. App journals get the same substitutions: replay their tests before pushing.
- **The recording shell's environment is recorded.** Agents in SSH and agent tests record what they inherit, so a
  capture from an agent's shell records its session variables and `SSH_AUTH_SOCK`. The store masks
  `CLAUDE_CODE_MESSAGING_TOKEN` and stops on other credential-like names. Start captures without them: `env $(env |
  cut -d= -f1 | grep -E '^(CLAUDE|SSH_AUTH_SOCK$)' | sed 's/^/-u /') caffeinate -d -i python3 test/xcode.py --capture
  …`. After a stopped store, delete `build/captures`: it holds the values.
- **Paths of another checkout.** A worktree's path appears in the test host's `DYLD_*` and
  `__XCODE_BUILT_PRODUCTS_DIR_PATHS` and in process executables: name the full path and each non-generic component.
  Claude Code's project folder is the cwd with `/` written `-`, so give a path a stand-in that encodes the same way; a
  bare full-path needle masks the two forms differently and breaks Claude's recordings.
  Run the scrub and its check from the main checkout: a worktree lacks the Linux hosts' profiles
  (`build/linux-ssh.json`, `build/host-linux-ssh.json`), so both pass over those hosts' machine and boot ids.
- **Recorded in the test VMs** (`python3 test/vm.py test --capture …`; nothing is stored in the guest): store each
  run's `build/vm-tests/<run>/build/captures` with `python3 test/scrub.py store <captures> replays --vm`. This Mac's
  needles still apply: its paths and addresses reach the guests' recordings. The guests' own values are Tart's
  defaults (account `admin`, "Managed's Virtual Machine", random ids). `--vm` keeps "Last login" banner times: they
  are the VMs', and a terminal's state record holds its screen in a form `capture replace` cannot rewrite, so a
  replaced banner would fail the copy's replay.
- **Two login sessions** (a desktop one and an SSH one) give two launchd socket folders, each with a replacement of
  its own: `capture replace` refuses two needles with one value.
- **Short needles match binary.** A 3-byte needle (a time zone such as `CET`) can match integers inside records. When
  the scrub breaks such a capture, record that test again.
- **Before a push.** `python3 test/scrub.py hook` installs a pre-push hook in `replays/` and this checkout that
  searches every capture a push adds for this Mac's needles and refuses the push if one holds any.
  `python3 test/scrub.py check [PATH...]` searches the whole corpus;
  `python3 test/scrub.py tests replays Class/test...` scrubs tests already in it, in place.

### By hand

Keep the original captures private. Find the private values yourself and name them as needles; `capture replace`
rewrites exactly those, then checks that the helper still replays. There is no allowlist or denylist: agent output is
arbitrary text, a list of public words never ends, a list of private words misses the next account, host or path, and
masking blindly changes what parsers see. Only IPv4 addresses are found by their shape (`--ips`). Process lists keep
every name they recorded: name private process names as needles. Never edit recorded I/O to make a check pass. A
passing replay proves behaviour for this helper and these captures, not that every private value was found.

1. **Prepare.** Use a helper with the `capture` feature ([the capture tool](#the-capture-tool)) and the git-ignored
   folder `tmp/review/` (`umask 077; mkdir -p tmp/review`). Replay with the current helper first: a capture replays on
   the latest helper or is dropped. Copy every related capture (local and SSH helpers, app journals of the same case)
   into one input folder; a symbolic link is an error. One run gives every file the same substitutions.

2. **List what a run may record**: `test/leak.py --suite full > tmp/review/needles.txt` (the same arguments as
   `test/run.sh`; every host profile of the checkout is included whatever the selection). For this Mac and every SSH
   test host it prints account and full name, home and temporary folders, host names, machine, boot and hardware ids,
   network addresses, SSH host key fingerprints, git identity, the time zone, the parts of these, each machine's
   prompt (`account@host`), shell startup files linked elsewhere, what `ssh -G` resolves per profile, and this login
   session's launchd socket folder.
   - The time zone gets a random real zone of the same byte length, with a warning below 10 zones of that length; a
     zone no other shares its length with is handled by hand; UTC gives none.
   - After the recording, `test/leak.py … --captures build/captures` adds each login time the banners show, with a
     distinct time of the same shape on 1 January 1970.
   - `NOT REACHED` means a host's values are missing, not absent. Process lists are printed as `#` comments: copy
     their private parts as needles. Environments are not printed, since they can hold credentials: `capture grep`
     lists the helper's.
   - Recordings made before the runner handed tests UTC and `en_US.UTF-8` hold the account's own locale: name those
     values.
   - Delete the public values the draft holds (`Users`, `home`, `tmp`, `com`): a short or common needle changes public
     syntax and fails the replay check.

3. **The needles file**: one literal needle per line, searched everywhere, inside larger names and paths too; at one
   position the longest wins. A needle holding `/` is also found as JSON escapes it (`\/`), with its replacement
   escaped alike. Lines starting with `#` are comments.
   - `needle<TAB>value` replaces the needle. The value must have the needle's **byte length**: recordings hold lengths
     around it (frame and value lengths, sizes, terminal columns). `needle<TAB>needle` keeps a value `--ips` would
     replace.
   - Without a value the needle gets a mask of the same length and shape: letters and digits change within their kind,
     a UUID or IPv4 address becomes a random one. The mask depends on the needle's place in the list, never on its
     value, so the same file always gives the same output. A needle too short for a distinct mask is refused.
   - A mask keeps the shape (`robin07` gives five letters and two digits), and a guess can be checked against it.
     Choose the replacement yourself wherever the shape says something: names, host names, accounts.

4. **Search**: `"$HELPER" capture grep replays --needles tmp/review/needles.txt > tmp/review/found.txt` (literal, case
   sensitive; in each capture's path and in every record, raw and decoded). It prints, in order:
   - **the helper's environment**: every variable recorded at startup with its distinct values. No needle finds a
     credential nobody listed, so read every value: private ones are needles;
   - **needle matches**: one line per capture and needle, with the fields that hold it, at most `--limit` (500;
     `--from N` pages). The output contains the private values: never attach it.
   - A record or file it cannot decode is listed on standard error and the command fails ("privacy review is
     incomplete").

5. **Replace and verify in one command.** The output must be a new folder:

   ```sh
   "$HELPER" capture replace replays tmp/review/attempt-1 --needles tmp/review/needles.txt --ips
   ```

   - `--ips` adds every IPv4 address found, in records and paths, as a needle without a value. The needles file wins
     for an address it names; `value<TAB>value` keeps one (a 4-part version looks like an address).
   - Every original is read through first, then every rewritten capture is checked to read, before anything is
     written. `--dry-run` stops there. Reading rebuilds every synced state and refuses one that stays incomplete,
     except where that is expected: a cut capture, a lossy datagram stream, a state its receiver acknowledged whole, a
     file read its reader released.
   - Then the helper captures replay as recorded and as rewritten (`tmp/review/attempt-1.replay-original/`,
     `.replay-candidate/`). Any that does not is printed as `NOT REPLAYING` and the command fails.
   - App journals get the same substitutions, but only their app tests can replay them: run those tests on the Mac
     before relying on them.

6. **Check with plain tools too.** Captures are zstd around our binary records, with no hex or base64 layer of ours,
   so `grep` sees every literal needle but those cut, wrapped or inside another encoding, which `capture grep` sees:

   ```sh
   grep -v -e '^#' -e '^$' tmp/review/needles.txt | cut -f1 > tmp/review/plain.txt
   find tmp/review/attempt-1 -name '*.rpl.zst' -exec zstd -dcq --long=27 {} + | LC_ALL=C grep -aoFf tmp/review/plain.txt | sort | uniq -c
   ```

   On the originals it counts each needle; on the output it must print nothing but the values you kept.

7. **Review the candidate before publishing.** A zero exit means the replay succeeded, not that the files are private.
   Search the candidate again for the needles and the broader shapes (`/Users/`, `/home/`, `@`), and read terminal
   output and user and model text. Replay reports and logs beside the output name original paths: keep them private,
   and attach only the reviewed captures.

**If verification fails, keep the evidence and find out why.** Never skip the check or drop a capture. If an original
fails, the helper or the capture does not match: replay with the run's own helper first. If only the candidate fails,
the needle changed syntax, a relation the helper or app derives (lengths, a hash of built-up text, parsed numbers,
case changes, sorting), or a value inside another program's encoding. Inspect the original at the record the replay
names, pick a narrower private component and start again from the original. If a value cannot be replaced without
changing behaviour, capture the scenario again with a non-private account or path.
