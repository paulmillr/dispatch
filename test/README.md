# Test commands

Run the commands from the repository root. The machines behind them are in [vm_testing](../docs/vm_testing.md),
recording and replay in [replay](../docs/replay.md), performance in [benchmarks](../docs/benchmarks.md).

Desktop tests need an unlocked desktop and take keyboard and window focus: prefer the test VM while someone uses the
host. Use a dedicated Linux test server, never `dispatch-manual-ssh`. Most Python commands accept `--help`; the
`unittest` scripts also take `-v` and a `ClassName.test_method` selector.

## Start here

```sh
bash test/run.sh ChatTests                # XCTest on this desktop
python3 test/vm.py test ChatTests         # XCTest in the macOS VM (a selection of only fast cases runs on this Mac)
bash test/run.sh --platform ios ChatTests # iPhone tests in the simulator (--platform watch for the Watch)
python3 test/all.py --suite full --vm dispatch-tests --shard-vm dispatch-tests-2   # Mac in two VMs and iPhone at once
(cd helper && cargo test --offline --features dispatch-helper/capture)             # the helper
```

`all.py` runs the Mac suite in the VMs (from `build/`) beside the iPhone suite on host simulators (from `build/ios`),
so the iPhone suite adds no wall time; `--with-watch` and `--with-rust` add those. When you start them yourself, start
the iPhone suite only once the Mac full run's host Release build has finished
(`build/vm-tests/<run>/release-build.log` ends with the app's path): that build replaces the shared
`build/helper-rust/bin`, and live iPhone cases running across the swap fail with "The linked helper did not start".

## XCTest on the current Mac

`./build.sh --test [options]` sets up a Mac and runs the tests. It asks before installing the pinned Codex, Claude
Code, Pi, Antigravity, Grok and tmux ([`scripts/test-tools.lock.json`](../scripts/test-tools.lock.json), by version
and SHA-256). They stay under `build/`, linked from `build/test-tools/bin`; ordinary app builds do not install them.
`bash test/run.sh` runs without any download.

- `DISPATCH_SETUP_OFFLINE=1` prohibits downloads. `DISPATCH_TEST_ANY_TOOL_VERSION=1` lets an offline Mac test with the
  newest installed build of a tool whose pinned version is missing, and names each substitute.
  `python3 -B scripts/setup-test-tools.py --dry-run` shows what would happen.
- The test bundle pins the app's appearance to Dark, so the system setting does not matter.
- Setup changes no permission, sudo policy or system setting. Desktop tests need the Screen Recording permission.
- Test runs set `DISPATCH_UNPRIVILEGED_SSHD=1` and run the SSH fixture's sshd as the current user, without sudo.
  Recordings name that fixture, so `0` (a root sshd through passwordless sudo) replays none of the SSH recordings.
- **Turn Reduce Motion off** (macOS Accessibility settings): animation tests skip with it, which the runner counts as
  a failure, or time out.
- **Turn crash dialogs off** on a test machine (`defaults write com.apple.CrashReporter DialogType none`) and dismiss
  any that are queued: they take focus from the test app. Then activate another app, since a windowless
  UserNotificationCenter can still own the focus. No runner checks this or Reduce Motion for you.
- A runner without its prerequisites is not a passing full suite.
- The runner checks the fixture homes of the run and fails on leftover agent processes or package folders
  (`build/TestFixtureResources.json`). Failure logs and session files stay.

### `run.sh`

Prepares dependencies offline, regenerates the Xcode project and starts `xcode.py`. `run.sh`, `xcode.py` and
`vm.py test` take the same selection:

```sh
bash test/run.sh                                  # fast checks only
bash test/run.sh --suite full                     # full correctness; exhaustive adds the whole live matrix
bash test/run.sh --suite exhaustive --list        # show the selection, run nothing
bash test/run.sh ChatTests TmuxIntegrationTests/testX --recheck   # exactly these; --recheck forces the build check
bash test/run.sh --skip DispatchTests/SSHLinuxIntegrationTests    # repeatable; excludes only what it names
bash test/run.sh --benchmarks                     # benchmarks are opt-in and imply full
```

The tier of each case is in [suites.json](suites.json). New cases without one stay in full and exhaustive; `disabled`
ones run only when named. An explicit selector cannot be combined with `--suite`, and it also runs the benchmarks it
names. Full keeps detailed plain-local agent tests, focused transport checks and every security, reattachment,
host-isolation and platform regression; exhaustive adds the detailed live matrix and the 20-cycle reconnect stress.

A case belongs in fast only if it needs no desktop focus, live agent or SSH host, and does none of these: creates
`UserDefaults(suiteName:)` (it writes a plist into the real `~/Library/Preferences`; the default stores are safe,
since `DISPATCH_TESTING=1` makes `UserDefaults.app` nil and `Home.url` a temporary folder); proves with a fixed sleep
that something did *not* happen, or asserts inside a real wall-clock window; calls `TerminalRuntime.shared.start()`.
Local python3 fixture peers over pipes are fine.

**Linux SSH tests from this Mac** read a connection profile from `build/linux-ssh.json` (host-detection tests:
`build/host-linux-ssh.json`; the two can be the same). A profile for the Lima test VM, through Lima's forwarded port
with Lima's own key, so nothing in the VM changes (Lima names the guest account after yours):

```json
{"destination": "<your account>@dispatch-linux-test-server",
 "options": ["-F", "/dev/null", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes",
             "-o", "UserKnownHostsFile=<checkout>/build/linux-ssh/known_hosts", "-i", "<home>/.lima/_config/user",
             "-p", "<sshLocalPort from limactl list --json>", "-o", "HostName=127.0.0.1",
             "-o", "HostKeyAlias=dispatch-linux-test-server", "-o", "ConnectTimeout=5"],
 "codex": "/usr/local/bin/codex", "claude": "/usr/local/bin/claude", "pi": "/usr/local/bin/pi",
 "supportedTmux": "/opt/dispatch-test-tools/tmux/bin/tmux"}
```

Paths are absolute. `build/linux-ssh/known_hosts` holds `dispatch-linux-test-server` followed by the VM's
`/etc/ssh/ssh_host_ed25519_key.pub`. Optional keys, in a host-detection profile:
`distribution` and `label` (defaults `ubuntu`, `Ubuntu 26.04`); report runs with those apart from the Ubuntu VM's. The
profiles in `/Users/admin/dispatch-tests/` are the fallback for the macOS VM runners. While a profile exists,
`test/scrub.py` also derives needles from that VM: delete the profiles when done, but keep them current while pushing
`replays/`, whose pre-push hook reads them too.

### `xcode.py`

The runner below `run.sh`, for a prepared project. It reuses a build only when input and product fingerprints match,
always runs XCTest, and rejects failed, empty, unexpectedly skipped, missing or repeated cases even when the summary
is green. A case is ended after 300 s. Reports go to `build/Test*.json` and `build/TestResults.xcresult`; the timing
report compares with `test/baseline-timings.json`, and a changed selection there is no speedup.

Before anything builds it refuses, and lists the lines of, sources that read machine facts directly or run processes
themselves ([replay](../docs/replay.md#writing-tests-that-replay)), and any `Dictionary(uniqueKeysWithValues:` in
`Dispatch/` without a reason on the same line (`// unique-keys: <why>`): a repeated key traps, and the app's keys
often come from a helper, a host or a transcript, so use `uniquingKeysWith:`. Test sources are not checked;
`xcode.test.py` checks `Mobile/` too.

### `release.py`

The full and exhaustive suites also build the hardened Release app, launch it outside XCTest, check that a window and
a real terminal stay alive, and quit it (a temporary home; log in `build/release-smoke/`).
`python3 -B test/release.py --app path/to/Dispatch.app` checks an existing build. Use a disposable Mac with zsh as the
login shell.

### Bugs only a Release build or a real home shows

XCTest, here and in the VM, runs the Debug app on a test home that macOS does not guard. Two kinds of bug pass every
suite there:

- **Release optimizer bugs.** The Swift optimizer (`-O`) can miscompile code that works in Debug (see
  [Release optimizer](../docs/architecture.md#invariants)). Anyone building with `./build.sh --release` sees them.
- **macOS privacy prompts.** A first read of the real `~/Desktop`, `~/Documents`, `~/Downloads` and the other places
  `ProtectedFolders` lists, even an `O_EVTONLY` open for a watch, raises the "would like to access…" prompt. The
  calling thread waits until someone answers it, and every new ad hoc signed build counts as a new app and asks again.

To reproduce them, run the Release app on a real Mac, on its user's real home:

```sh
./build.sh --release                                    # DISPATCH_HELPER_SYMBOLS=1 keeps the helper's symbols
open -n build/Build/Products/Release/Dispatch.app --args -localAgentsChoice no
osascript -e 'tell application "System Events" to keystroke "3" using {control down, command down}'   # Files
screencapture -x build/release-check.png               # look at the result
sample "$(pgrep -f 'Release/Dispatch.app/Contents/Resources/dispatch-helper local')" 2   # where the helper is
```

- A Release app prints no `diagnostic()` lines. Reading the unified log (`/usr/bin/log stream`/`show`) needs Full Disk
  Access for the terminal and comes back empty without it. For a temporary probe, append lines to a file in `/tmp`.
  Take the probe out again: tests refuse direct I/O outside `System`.
- With `DISPATCH_HELPER_SYMBOLS=1`, `sample` names the helper's functions. Rust threads parked on a channel or a lock
  show up as `semaphore_wait_trap`, so an "idle" thread may be a blocked one.
- A pending privacy prompt outlives the process that raised it. Don't answer it unless that's what you're testing: the
  answer is kept for the app (`tccutil reset SystemPolicyDesktopFolder <bundle id>` clears it).

Close the Release app afterwards. A helper blocked on a prompt ignores SIGTERM and needs `kill -9`.

## macOS VM orchestration

Preparing a host, the VMs, sharding, Linux pairing and recovery are in [vm_testing](../docs/vm_testing.md).

### `vm.py`

`--vm NAME` goes **before** the subcommand (`setup`, `rust`, `test`, `linux`, `clone-shard`, `stop`); the default is
`DISPATCH_VM`, then the local inventory, then `dispatch-tests`.

```sh
python3 test/vm.py --vm dispatch-tests test --suite full
python3 test/vm.py --vm dispatch-tests test SSHTransportTests --recheck
python3 test/vm.py --vm dispatch-tests test --failed RUN_ID   # a run under build/vm-tests/, its folder or TestSummary.json
```

- Tests run this Mac's Debug build, copied into each guest; `--guest-build` builds in the guest with its Xcode.
  `--shards auto` uses a second VM when it exists, fits and saves time.
- **A selection of only `fast` cases runs on this Mac instead**, through `xcode.py`, one such run at a time across
  checkouts. `--in-vm` keeps it in the VM; `--live`, `--capture`, `--guest-build` and shards always stay there.
- Each run first copies the tree's sources, uncommitted edits included, and `replays/` into the guest. The copy is
  incremental (`test/vmsync.py`): the host keeps each path's stat values as last sent. A missing or day-old record,
  another checkout's token in the guest, a path that changed type or over 3,000 changes take the full
  `rsync --checksum` again.
- Every synchronized source must be an entry at the top of its base. A relative rsync through a deeper path
  (`build/cargo/registry` from the workspace) deletes everything else in the folders it passes, the guest's
  `build/rust` and `build/tools` among them. Restore those with `vm.py rust` and `vm.py setup`.
- Results are in `build/vm-tests/<run>/`, timing profiles in `tmp/profiling/test-runs/`. The VM stays running.

`vm-guest.sh` is the guest's entry point, started by `vm.py`; outside fast runs it checks the desktop first (logged
in, unlocked, Retina size, Metal). `host-linux.py [--vm NAME] [--server NAME]` runs the host-detection tests against a
Linux server of their own (`dispatch-host-detection-tests`).

## Portable helper and shell tests

```sh
xcrun swift test/contrast.swift          # the terminal's contrast shader against an independent colour oracle (needs Metal)
python3 test/terminal-shell.py           # shell integration with hostile folder names
python3 test/shell-config-audit.py -v    # custom Bash, Zsh and Fish startup files, in real shells with temporary homes
python3 test/tmux-config-audit.py -v     # custom tmux configuration and prefix tables, on private sockets
```

The two audits build production code, download nothing and need no desktop. `AUDIT_BASH`, `AUDIT_FISH`, `AUDIT_TMUX`
and `RUSTC` choose other binaries; `AUDIT_TMUX_BUILD` moves the tmux audit's build cache
(`/private/tmp/dispatch-tmux-audit-build`). They do not drive the app or live SSH.

### Hostile values and seeded tests

These feed what a compromised host's helper, or a program in a terminal, could send, made from a fixed seed: integers
at their edges, empty and very long strings and lists, repeated ids, and in Rust also malformed, cut and bit-flipped
input. The same seed gives the same cases, and a failure names its seed, case and step.

- **The hostile host** (`helper/bin/src/parts/ssh.fixture.test.rs`, `a_hostile_hosts_…`; its header lists what is
  checked): every notification and command result kind in the schema, so a kind added later is covered, sent beside an
  honest host that must go on. `DISPATCH_HOSTILE_SEEDS=<n>` runs every batch for n seeds (minutes instead of seconds).
- **Seeded streams**: the tmux control stream (`helper/multiplexers/src/tmux/fuzz.test.rs`), the terminal
  (`helper/term/src/fuzz.test.rs`), JSON (`helper/protocol/json/src/json.test.rs`) and transcripts
  (`helper/bin/src/parts/chat/overview.test.rs`): no panic, and memory within their caps.
- **The apps' consumers** (`DispatchTests/HostileValues.swift` and `HostileValueTests.swift`, compiled into the Mac
  and iPhone tests; `HostileMacValueTests.swift`; `Mobile/Tests/HostileMobileValueTests.swift`): the same kind of
  values through the apps' real decoding and model code. A case logs its seed and index before it runs, so a trap,
  which ends the test process, names its case.

```sh
cd helper && cargo test --offline -p dispatch-helper --lib a_hostile_hosts
cd helper && cargo test --offline -p dispatch-helper --lib random_transcripts
cd helper && cargo test --offline -p dispatch-protocol-mux --lib random_control_streams
cd helper && cargo test --offline -p dispatch-protocol-term --lib random_terminal_input
cd helper && cargo test --offline -p dispatch-protocol-json --lib
test/run.sh --platform ios HostileValueTests HostileMobileValueTests
```

A plain `cargo test` in `helper` tests only the workspace's default member (`bin`, `dispatch-helper`): name the other
crates with `-p` (or use `--workspace`).

### Helper Rust suites

```sh
cd helper && cargo test --offline --features dispatch-helper/capture --no-fail-fast   # dispatch-helper: lib and its test binaries
cd helper && cargo test --offline --workspace --no-fail-fast                          # every crate
```

They need the pinned tools in `build/test-tools` (`python3 scripts/setup-test-tools.py`; a worktree copies them,
below) and, on a Mac, `/usr/bin/cc` (the process tests build stand-in agents with it). `interop`'s live tests compare
with stock mosh (`mosh-client`, `mosh-server`) and need `script` and, for one case, `setsid`, found on the run's PATH
(a Mac's Homebrew mosh counts); without one a test prints `NAME: skipped, needs PROGRAM` and passes. Tests that need
what only Linux has (strace, `/proc`, namespaces) or a real agent are ignored with their reason in the output
(`ignored, …`); `--include-ignored` runs them. Why some tests do things differently on a Mac: helper/bin/README.md,
Tests.

## Agent chat fixtures

Fixtures run the real installed agent CLIs against a deterministic loopback model: no API key, inherited credentials
removed, and personal config untouched. They are not a network firewall. Use new or empty `--keep` folders; CLI-path
flags override PATH. Provenance: [Fixtures/README.md](../DispatchTests/Fixtures/README.md).

```sh
python3 test/codex-chat.py --keep /tmp/new-results                    # also claude-chat.py [--endpoint-only], pi-chat.py, pi-bridge.py
python3 scripts/codex_fixture.py serve --no-hooks --state /tmp/demo   # by hand; run the printed launch command
#   launch --codex-arg=-c --codex-arg='model="m"' ...   passes options on to the Codex TUI
python3 scripts/seed-codex-history.py --state /tmp/demo --turns 60    # then serve + launch --resume SESSION_ID
```

### Offline Codex scrolling fixture

`python3 scripts/offline-codex-demo.py serve`, then `... resume` in a Dispatch terminal after "History ready". The
first run creates 120 real turns in `offline-chat-state/`. `--state`, `--turns`, and `--paragraphs` change the
dataset, and size options apply only at creation. This exercises local rendering, not SSH. Profiling:
[benchmarks](../docs/benchmarks.md#chat-rendering).

### Claude and Pi Messages fixture

```sh
python3 scripts/claude_fixture.py serve                # state /tmp/dispatch-claude-demo; --port, --delay
python3 scripts/claude_fixture.py launch [--integration] [--hooks] [--api-key-helper] [--resume UUID]
python3 scripts/pi_fixture.py [--session ID] [--pi PATH]
```

Prompt keywords combine: `thinking`, `tool`, `permission tool`, `question`/`multiple questions`, `formatting`/`long`;
anything else echoes. `claude_subagent_fixture.py` adds `subagent`, in a file of its own: the Linux recordings hold
`claude_fixture.py` as it is. Claude runs with an isolated `CLAUDE_CONFIG_DIR`. With `--api-key-helper` its settings'
`apiKeyHelper` prints the dummy key from `FIXTURE_CLAUDE_KEY` instead of `ANTHROPIC_API_KEY`, and `requests.jsonl`
marks such requests `"auth": "helper"`. Pi runs with `STATE/pi-home` and only `bash`. Pi RPC waits for
`agent_settled`, not `agent_end`.

### Antigravity (agy) Gemini fixture

The pinned macOS CLI is installed as `agy`, as Google's installer does. A symlink to the archive's `antigravity`
executable alone leaves the process named `antigravity`, so discovery misses it.

```sh
python3 test/vm.py test --live ChatEndToEndTests/testAntigravityChatSendsAndApprovesThroughTerminal
(cd helper && cargo test --offline -p dispatch-helper --lib agy)
python3 scripts/agy_fixture.py serve                   # state /tmp/dispatch-agy-demo; --port, --delay
python3 scripts/agy_fixture.py launch [--agy PATH] [--home DIR] [--untrusted] [-- agy args...]
```

Prompt keywords are case-sensitive substrings of the newest `<USER_REQUEST>`:

| Keyword | What the model does |
| --- | --- |
| `thinking` | A thought part first; combines with the others |
| `tool` | `run_command` `echo fixture-tool-ran`; the reply after a tool is `The tool finished.` |
| `sleepy tool` | One long command, once per conversation |
| `parallel` | Two commands |
| `question` | `ask_question`, Red/Blue; the reply adds `Answers received: A1: Red` |
| `write file`, `read file`, `edit file` | `write_file` of `work/fixture-written.txt`, `read_file` of its first line, `edit_file` replacing "fixture" in it |
| `steps` | `update_steps`, a three-step checklist |
| `background task` | `run_command` of `sleep 90; echo fixture-background-<n>` with a 500 ms `WaitMsBeforeAsync`, so it becomes a background task; each request starts one more |
| `kill task` | `manage_task` kills the newest task still running |
| `subagent` | `invoke_subagent` of a `research` subagent that works 12 one-second ticks, then goes idle; agy's own turn after that replies `The subagent finished.` |
| `slow` | 30 one-second ticks; stops when the client disconnects |
| `long` | A long reply |
| `error 429`, `error 500` | That error. agy retries 429 with backoff (9 attempts): cancel the turn with Escape |
| `empty` | An empty reply. agy retries it at once, forever, so the fixture answers normally after 20 to the same prompt |

Anything else echoes `Antigravity fixture reply: <prompt>` word by word. A `FIXTURE_BARRIER_<hex>` prompt
([below](#model-fixturespy)) holds only the request that opens the turn, not its tool follow-ups.

- `launch` waits for the server's `/health`, then seeds `STATE/agy-home` (agy's `HOME`) and keeps any other keys, such
  as installed hooks. `settings.json` gets `"modelProvider": "gemini"` and `STATE/work` in `trustedWorkspaces`, and
  `cache/onboarding.json` the onboarding flags.
- **agy silently ignores a settings file that doesn't parse and falls back to Google sign-in**, which can open a
  browser. So `launch` refuses to start agy unless the file parses and selects `gemini`.
- With `--untrusted` agy starts in `STATE/untrusted`, a folder the settings do not trust, so it asks "Do you trust the
  contents of this project?" before its prompt shows.
- agy runs in `STATE/work` with a minimal environment: `PATH`, terminal, locale, `TMUX*` and `DISPATCH_*` only, `HOME`
  and `TMPDIR` inside the state, the dummy `GEMINI_API_KEY`, and a `GOOGLE_GEMINI_BASE_URL` pointing at the fixture.
  The fixture is also its `HTTP(S)_PROXY`: it answers every `CONNECT` and proxied request with 403 and logs the
  target, so agy's updater, telemetry (`play.googleapis.com`), gstatic and GitHub requests end there.
- `requests.jsonl` has one line per request with a `kind` (`post`, `get`, `connect`). Model calls also record `model`,
  `method`, `request` (the prompt), `after_tool`, `scenario`, the tool names and `contents`. Each new conversation
  also sends a tool-less title request (`scenario` `title`).


### Grok Build fixture

```sh
python3 test/chat-torture.py grok grok-unified          # real Grok 1.x and 2.0 in tmux: each feature, then the torture plans
(cd helper && cargo test --offline -p dispatch-helper --lib grok)
python3 scripts/grok_fixture.py serve                  # state /tmp/dispatch-grok-demo; --port, --delay
python3 scripts/grok_fixture.py launch [--grok PATH] [--home DIR] [--untrusted] [--steer] [--status-line] [-- grok args...]
```

`--minimal` runs them in Grok's minimal mode (`DISPATCH_TEST_SCREEN=minimal` for one process test); run both before taking a new
version. `grok-unified` is the 2.0 line (`DISPATCH_TEST_GROK=grok-unified` picks it for one process test); the model calls whichever
tools the Grok that asks has. The VMs have 1.x only.

An OpenAI-style model on localhost. No account is needed: `launch` writes `STATE/grok-home/.grok/config.toml` with three
models of the fixture's own, and the same server is Grok's proxy, which refuses every tunnel and logs it
(`requests.jsonl`, `"kind": "connect"`). Grok runs in `STATE/work` with a minimal environment and what its own tests switch
off. It draws its UI on stderr: do not redirect that.

Prompt keywords are substrings of the newest message, the first that fits; `thinking` combines with the others:

| Keyword | What the model does |
| --- | --- |
| `slow` | 30 one-second ticks; stops when the client disconnects |
| `question`, `two questions` | `ask_user_question`: Red/Blue; then also sizes, of which several can be chosen |
| `write file`, `read file`, `edit file` | `search_replace` and `read_file` on `work/fixture-written.txt` |
| `steps` | `todo_write`, a three-step checklist |
| `background task` | A 90-second command run in the background |
| `parallel`, `tool` | Two commands, one command. Each writes a file, so a test sees whether it ran |
| `sleepy tool` | A command of 8 seconds |
| `subagent` | `spawn_subagent`, which works 12 ticks; Grok then reports it in a turn of its own |
| `make a plan` | Plan mode, a plan in `plan.md`, and its review; then the answer Grok got to it |
| `/goal …` | Its planner writes a plan Grok accepts, asking first; then the goal's text is the keyword. The model Grok asks whether the goal is done answers nothing usable, so the goal pauses after a round |
| `long` | A long reply |
| `error 400`, `error 429`, `error 500` | That error. Grok retries 500 up to 50 times: cancel the turn with Ctrl+C |

Anything else echoes `Grok fixture reply: <prompt>`. With `--untrusted` Grok starts in `STATE/untrusted`, which has hooks of
its own: Grok asks only about a folder that has something to trust. With `--steer` it takes a message sent while it works
into the running turn (`GROK_FOLLOW_UP_BEHAVIOR`).

### Chat torture test

```sh
python3 test/chat-torture.py                        # every agent, three fresh plans each: about a minute and a half
python3 test/chat-torture.py claude --seed 4711 --trace   # one plan again, with each device's view of the chat
python3 test/chat-torture.py --only kill --seeds 10
python3 test/chat-torture.py --log docs/tmp/chat-torture.md   # append the results to a file
```

The real agents, offline against the loopback models above, in a private tmux. Two devices (two helpers of one account)
send numbered messages while helpers are killed or frozen and links end in the middle of a request
(`helper/bin/tests/process/torture.rs`). What the model was asked is then compared with what each device was told: no
message twice, none lost without a word, no two joined, the queue in order, and the chat at rest by itself. It also checks
that Codex runs what comes over its App Server on the model, permissions and speed chosen in its terminal.

- Run it before a release, before taking a new agent version, and after changing how Chat sends, queues or reconnects. It
  needs the pinned agents and is no part of `cargo test` (its cases are ignored there).
- Plans are random: **one pass proves little**, and a failure names its seed. The seed fixes the plan, not the timing, so
  repeat it a few times.
- "Left to the user" counts messages nobody could account for (killed between the queue's claim and the paste). A few in
  hundreds is expected, and more than that is a regression although nothing fails.
- `agy --seed 834500` has two devices send within about 20 ms: before helpers took turns to type (`Backend::turn`), their
  texts joined in the prompt and "the chat did not come to rest".

### Native Chat validation

Batch the relevant classes in one `vm.py test` run: Chat\* (discovery, drafts, queue, side, patch, presentation),
Claude\*, Pi\*, and the SSH reconnect, recovery and lifetime classes. For remote Claude or Pi, pair the Linux server
with `--agent` and run `SSHClaudeIntegrationTests SSHLinuxClaudeIntegrationTests` or the Pi equivalents. Coverage is
ARM64 only: Intel macOS and Linux x86-64 agents are untested.

### Process statistics checks

The helper's `plugins/stats` tests cover the native collectors. `SSHProcessStatisticsIntegrationTests` is the live
check; its Linux case uses the Linux profile (`build/linux-ssh.json`), which must not name a preconfigured
ControlMaster.

### UI checks

For motion or layout changes, run `InterfaceMotionTests UIWalkthroughTests SplitSizingTests
SettingsSynchronizationTests TerminalIntegrationTests`. Then check by hand: rapid sidebar reversal, divider restore,
full screen, and Reduce Motion. Picker walkthroughs keep their timings in `build/chat-walkthrough-validation/`.

### `model-fixtures.py`

Checks the barriers of the local model endpoints and the shell FIFO barrier; no agent CLI or desktop needed. A prompt
beginning with `FIXTURE_BARRIER_<32 lowercase hex digits>` publishes `accepted.json`, then waits for
`barriers/<id>/release`. `completed.json` records `delivered`, `cancelled`, `disconnected`, `timed_out` or `failed`;
`completions.jsonl` keeps request outcomes. Reusing an ID is an error. These records do not prove that the app
finished: the revocation tests also watch the real agent's completed turn.

## Runner checks and shared utilities

| Script | What it is |
| --- | --- |
| `setup.py`, `benchmark.py`, `vm-runner.py`, `xcode.test.py`, `vmsync.test.py`, `leak.test.py`, `speedup.test.py` | Unit tests of the setup, benchmark, VM, XCTest, sync, scrub and shard runners. They contact no server and build no app. |
| `capture.test.py` | Capture collection; `DISPATCH_CAPTURE_TEST_SOURCE=<capture>.rpl.zst` runs it on a real native capture |
| `quality-metrics.py` | Tests `scripts/quality-metrics.py`; needs `lizard==1.24.0` |
| `profile.py OUTPUT_JSON STAGE COMMAND…` | Appends a timed stage to a report and passes the command's exit code on |
| `environment.py`, `selection.py` | Imported by the runners: the local inventory ([vm_testing](../docs/vm_testing.md#existing-local-test-resources)) and the selection rules |

## Writing tests

Replay rules (I/O through `System`, waits, ids, teardown) are in
[docs/replay.md](../docs/replay.md#writing-tests-that-replay). Besides those:

- **Test data is fictional.** No real names, emails, hosts, keys or GPG fingerprints, not even in comments: use "Sam
  Example <sam@example.com>", "Robin Example", `0123456789ABCDEF…`. Captures are scrubbed by needle, so a real value
  in a fixture is also a needle collision waiting to happen.
- **tmux always gets its own socket.** Shells started from an agent or a terminal inherit the user's `$TMUX`, and a
  tmux client uses the socket named there unless `-S`/`-L` is given: `TMUX_TMPDIR` is no isolation while `$TMUX` is
  set. Fixtures run `env -u TMUX tmux -S <private socket> …`. Never run a bare `tmux kill-server`, and never
  `pkill`/`killall` tmux, ssh or sshd: end only the pids the fixture started and recorded. The helper already
  strips `TMUX` and passes `-S` (`helper/bin/src/native/tmux/find.rs`).
- **Typing into an agent over SSH.** A command and its Return sent as one burst arrive as a paste, and agents do not
  submit a paste. Type the command, wait until the screen echoes it, then press Return.
- **Tests live in the test home.** Every terminal and agent a test starts gets the run's test home as HOME
  (`System.home`), and a new tab's shell is a login shell without login(1): no "Last login" line, no write to the
  account's login records. A test that must look at the account's own files names them through `System.machine.home`
  (the runner's `account` link). `AppFilesTests` checks both, the helper's `native.rs` `logs_in` and
  `System.Machine.launch` are where they are decided.
- **Long lines into a starting shell.** A window's first output (an SSH login's "Last login: …") shows before its
  login shell reads anything, and until the shell's line editor runs the tty takes a typed line in canonical mode, at
  most 1024 bytes (MAX_CANON): the rest of a longer line is dropped, its Return too, and the command never runs. Type
  such a line after `TerminalTestSupport.settle(terminal, prompt: true)`.
- **Accessibility ids inside a chat bubble.** On the Mac a bubble's `chat-message-<row>` identifier is what every
  element inside it reports; an inner control's own identifier never shows in `accessibilityFrames`. Look controls up
  by the bubble id plus their label (`accessibilityFrames("chat-message-" + id, label: …, in:)`). A SwiftUI Button
  inside another Button's label merges into the outer one: put it beside.
- **Removed setting values.** When a setting loses a case (a font, a theme), don't add its old name to a migration
  test list: the decoder falls back to the default for any unknown value, so one made-up value ("Removed Font") covers
  it, and a list of real removed names reads as if they were still supported. Name an old value only when it maps to
  something other than the default.

## Worktrees

A second checkout (`git worktree add`) builds and tests like the main one once it has the main tree's tools. Link or
`cp -cR` `build/{rust,rust-downloads,cargo,tools,test-tools,downloads}` from the main tree; for the iPhone and Watch
apps also copy `build/mobile-ssh` (the XCFramework the project links *and* its `target`: without `target` the next
simulator build recreates the framework with one slice). Keep worktrees outside `/tmp`: a `/tmp` vs `/private/tmp`
executable path fails SSH consent's origin check in every SSH-login test. A worktree has no `replays/`: pass `--live`,
and the build's corpus check only warns.

`test/xcode.py` always uses `/tmp/dt-journal` and points its `checkout` link at the tree that ran last, so two
checkouts running tests at once break each other ("…/dt-journal/checkout/… couldn't be opened"). Run one at a time
(for example `until mkdir /tmp/dispatch-main.lock 2>/dev/null; do sleep 15; done; …; rmdir /tmp/dispatch-main.lock`).
`test/vm.py` syncs the tree it runs from, uncommitted edits included, so hold the same lock around VM runs when
several checkouts share the VMs, and check another session's work from a worktree of HEAD plus only your files (its
uncommitted SSH changes fail SSH replays with `open.command lifetime` mismatches).

Baselines ("did this fail before my change?") are built in a worktree of the commit in question, never by reverting
files in a shared tree for a while: a commit made meanwhile would capture the reverted state. In scripts that set up a
scratch tree, `cd <tree> || exit 1` on its own line and use absolute paths for `rm`, `cp` and `mv`: a failed
`git worktree add` or `cd` otherwise retargets every relative path at the main tree (that once deleted `replays/`).

`git worktree remove` deletes the worktree's ignored `build/` too: copy screenshots and reports out first. Agents in
parallel trees share the simulators' recording service, so `pkill -f recordVideo` from one cuts another's recording;
stop only the pid you started.

Merging branches made in parallel worktrees: `Dispatch.xcodeproj/project.pbxproj` and
`DispatchMobile.xcodeproj/project.pbxproj` conflict every time (take either side, then
`python3 scripts/generate-project.py`), and `test/suites.json` conflicts on neighbouring additions (union the `cases`,
keeping the base order). A branch that adds protocol fields carries its
`helper/protocol/messages/api/<N>.json` and the generated output. Two branches that changed the same unreleased `<N>`
need both additions in that file, with no id used twice and the fields already on the base branch first; then build again
for the generated output.

## Troubleshooting

| Symptom | Cause and fix |
| --- | --- |
| Build fails only at `CodeSign Dispatch.app`: "bundle format unrecognized … In subcomponent: …/PlugIns/DispatchTests.xctest" | An interrupted test run left an empty `DispatchTests.xctest` skeleton in the Debug app. Remove that folder (it holds no files) and build again. The full log is under `build/logs/`; it has no `error:` line. |
| `vm.py test` ends with "VM runner: Build inputs changed during compilation; rerun the tests" after a successful build | A tracked file changed while the host built (a doc or a test edited meanwhile counts, in any session sharing the checkout). Rerun, and leave the tree alone until the tests start. |
| `cargo` in `helper` says "rustup could not choose a version of cargo to run" | The shell's `cargo` is rustup's, which has no default toolchain here. Use the checkout's: `PATH="$PWD/../build/rust/bin:$PATH" CARGO_HOME="$PWD/../build/cargo" cargo test --offline …` from `helper`. |
| Helper build reports missing items that `grep` finds in the source | Cargo fingerprints by mtime, and a tool restored old mtimes on the edited files. `git diff --name-only -- helper/ \| xargs touch`. |
| An OCR wait fails with `Fixture wait … checks=1` | One expensive check, not a stuck UI: a missed read runs a dozen Vision passes (~6 s), longer than the 5 s wait, and a capture taken right after a change can hold the previous frame. |
| Every UI case fails with `CancellationError`, or SCK error -3811 | Another test host is running (another session's run). `pgrep -fl "xcodebuild\|Dispatch.app/Contents/MacOS/Dispatch"`, then rerun. Keep screenshots in a uniquely named folder. |
| Focus asserts (`isKeyWindow`, full screen) time out on the host | Another app is frontmost and a background-launched test host cannot take focus. Run in the VM, or with someone at the desktop. Unattended, a loop beside the run can hand it focus: every 1.5 s find the test host by its derived-data path (`pgrep -f "<derived data>/Build/Products/Debug/Dispatch.app/Contents/MacOS/Dispatch"`, never a user's own Dispatch) and `osascript -e 'tell application "System Events" to set frontmost of (first process whose unix id is <pid>) to true'`; stop it afterwards (it steals focus). Wrap unattended host runs in `caffeinate -d -i`: a locked desktop skips walkthrough cases. |
| A feature works in every suite but not in someone's own build | They build Release, or it touches their real home: neither runs in XCTest. Reproduce with the Release app ([Bugs only a Release build or a real home shows](#bugs-only-a-release-build-or-a-real-home-shows)). |
| `--capture` prints "stored N new captures" but exits 1 | `build/captures` held an earlier capture, and that is what was stored. Move it away first; trust a capture only with exit 0 and the case listed as passed. |
| Exhaustive `--capture` runs out of ptys | `sudo sysctl kern.tty.ptmx_max=999`. |
| Codex fixtures exit at once (IsADirectoryError) | `TEST_RUNNER_DISPATCH_TEST_FIXTURES` names a ledger *file* the fixtures append to, not a folder. Leave it to `xcode.py`. |
| iPhone keyboard assertions fail while `app.keyboards.firstMatch` exists | An earlier `typeKey` made the simulator minimize the software keyboard (its frame sits below the window). `xcrun simctl spawn <udid> defaults write com.apple.keyboard.preferences AutomaticMinimizationEnabled -bool NO`, then shut down and boot the simulator. |
| iPhone UI test starts from earlier choices | The app's settings persist in the simulator: terminate the app, then `xcrun simctl spawn <udid> defaults delete <data container>/Library/Preferences/yachts.dispatch.mobile <key>` (a full path without `.plist`). |
| `test/ios.py` ends with `FAILED` and compiler errors | The iPhone test build failed: the runner prints the build's `error:` lines and the commands that failed, counts a run in which no `DispatchMobileTests` case ran as a failure, and ends its output with `OK` or `FAILED…`, so a tail of the output still says the outcome. |
| `vm.py test` refuses `SSHHostIsolationIntegrationTests` or `SSHProcessStatisticsIntegrationTests` | They need a Linux server: start one first with `vm.py linux` (above). |
| An iPhone build fails while `swift test` runs in `helper/protocol/swift` | Both apps take that folder as a local Swift package (`project-shared.yml`), so the iPhone build and `swift test` there work on the same package at once. Run `swift test` in `helper/protocol/swift` only while no iPhone build or `test/ios.py` run is going. |
| `xcodebuild test` of `DispatchMobileUITests` never returns after the result | It hangs archiving logs: bound it (`perl -e 'alarm 595; exec @ARGV' xcodebuild …`); the test's own result line counts. The xcresult's attachments (`xcrun xcresulttool export attachments`) include a screen recording, more reliable than hierarchy dumps, which list views hidden under a sheet. |

## Capture and replay runs

Tests replay their recorded I/O by default and run live when nothing is recorded for them. `--capture`, `--replay`,
`--live`, the corpus in `replays/` and the capture tool are in [docs/replay.md](../docs/replay.md).
