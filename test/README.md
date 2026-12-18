# Test commands

Run examples from the repository root unless a guest directory is explicitly shown.
Test entry points live here; build/setup tools and shared agent fixtures remain in
`scripts/`. See [VM setup and troubleshooting](../docs/vm_testing.md) and the
[performance benchmark guide](../docs/benchmarks.md) for longer workflows.

Desktop tests need an unlocked desktop and take keyboard/window focus. Prefer the
dedicated test VM while using the host. `./build.sh --test` prepares local build and test
dependencies; `bash test/run.sh` keeps build setup offline. VM provisioning can download its pinned image
and install dependencies. Linux runners require the existing archived VM/tool inventory.
Use a dedicated Linux test instance, never `dispatch-manual-ssh`.

Most Python commands accept `--help`. The `unittest` scripts also accept `-v`, `-q`,
`-f` (stop on first failure), and a `ClassName.test_method` selector. Shell wrappers
have no independent help parser. `profile.py` does not support
`--help`; `environment.py` and `selection.py` are import-only modules.

## Start here

```sh
python3 test/benchmark.py             # Fast benchmark-runner regression tests
python3 test/vm-runner.py             # Fast test-runner/cache regression tests
python3 test/model-fixtures.py        # Local endpoint/shell barrier regressions
python3 test/terminal-shell.py        # Shell integration directory-name injection regressions
python3 test/shell-config-audit.py -v # Custom shell startup configurations (real Bash, Zsh, Fish)
python3 test/tmux-config-audit.py -v # Custom tmux configuration and prefix audit
python3 test/vm.py test ChatTests     # XCTest in the dedicated macOS VM
bash test/run.sh ChatTests           # XCTest on the current desktop
```

The Mac and iPhone suites can run at the same time: the Mac tests run in the Tart VMs (from `build/`), the iPhone
tests on host simulators (from `build/ios`, sharded over up to 8 simulators). `test/all.py` runs them together, so the
iPhone suite (and with `--with-watch`/`--with-rust` the Watch and helper suites) finishes within the Mac VM wall time:

An iPhone `--capture` can run beside the Mac suite too: it stores with the Debug helper's own build
(`build/helper-rust/variants/local-capture`), not the shared `build/helper-rust/bin`, which the Mac suite's host Release
build replaces.

```sh
python3 test/all.py --suite full --vm dispatch-tests --shard-vm dispatch-tests-2  # Mac (2 VMs) + iPhone, concurrently
python3 test/vm.py --vm dispatch-tests test --suite full --shard-vm dispatch-tests-2  # or each on its own, in two shells
bash test/run.sh --platform ios --suite full
```

`shell-config-audit.py` compiles the production Rust startup generator, then runs
real shells with temporary homes and dummy commands. It needs macOS and `rustc`; set `AUDIT_BASH` and `AUDIT_FISH` to
additional shell binaries, and `RUSTC` if the compiler is not on PATH. It does not
download tools. The audit's findings are ordinary regressions now (`AUDIT_STRICT=1`
only matters for a case marked `known_bug`): Apple Bash profiles read once, Fish
wrappers as autoload files and XDG path lists, Zsh startup quoting/aliases and unset
variables, and quoted custom Bash executable paths. It tests shell startup in
interactive mode with piped input; it does not exercise the app UI or live SSH.

`tmux-config-audit.py` builds the production Rust tmux multiplexer and Swift prefix
logic, and uses private tmux sockets for local and relayed control streams. Set
`AUDIT_TMUX` to choose a tmux version. It covers the session's own prefix table reaching
the app's key handler, refused bindings, server window indices, and new panes running
`default-command`/`default-shell`.
The default temporary build cache is `/private/tmp/dispatch-tmux-audit-build`
(`AUDIT_TMUX_BUILD` overrides it). macOS must permit Unix sockets and Swift compiler
macros. No desktop focus or existing tmux server is needed. The Swift fixture
uses model stubs and copies the actual app table-selection and index-selection
methods and the `mux.prefix` reply type verbatim, fed with the real helper's reply;
it does not launch the app UI (`TmuxPrefixTableTests` does).

## XCTest on the current Mac

Use `./build.sh --test [options]` for first-time setup and test execution. It asks before
installing missing Codex, Claude Code, Pi, Antigravity, tmux, and herdr tools, pinned by version and
SHA-256 in [`scripts/test-tools.lock.json`](../scripts/test-tools.lock.json). Native CLI
packages are downloaded directly; tmux is built against pinned static libevent and
macOS ncurses using Xcode. Node, npm, and Homebrew are not needed. Binaries and caches
stay under `build/`, with executable links in `build/test-tools/bin`. Ordinary app
builds do not install these test tools. `DISPATCH_SETUP_OFFLINE=1` prohibits downloads.
`DISPATCH_TEST_ANY_TOOL_VERSION=1` lets an offline Mac test with the newest other installed build of a
tool whose pinned version is missing; setup names each substitute.
`python3 -B scripts/setup-test-tools.py --dry-run` shows the pinned downloads,
build commands, and local executable links without changing files.

```sh
./build.sh --test                          # Prepare tools, then fast checks
./build.sh --test --suite full             # Full correctness coverage
./build.sh --test ClaudeChatIntegrationTests
./build.sh --test --suite exhaustive --list # Read-only selection, no setup
```

Setup does not change permissions, sudo policy, or system settings. Desktop tests
still require an unlocked desktop and Screen Recording permission; isolated SSH
fixtures need no sudo by default: test runs set `DISPATCH_UNPRIVILEGED_SSHD=1`, the VM runner
too, and run the fixture's sshd as the current user. Recordings name that fixture, so `0` (a root
sshd through passwordless sudo) replays none of the SSH recordings. External Linux-host tests
need the configured test host. Missing prerequisites are not a passing full suite.
The test bundle pins the app's appearance to Dark, so the system appearance setting does not matter.
Animation checks also require Reduce Motion to be disabled in macOS Accessibility settings;
full and exhaustive runs check it first and stop with that message instead of timing out.
Disable crash-report dialogs on the test VM with
`defaults write com.apple.CrashReporter DialogType none`, and dismiss any already
queued crash reports. They can steal focus from the test app. Full and exhaustive
runs check this setting before starting; setup does not change it automatically.
After dismissing dialogs, activate another app: a windowless UserNotificationCenter
can still own focus and block the test app. Preflight also rejects that state or
any UserNotificationCenter windows and asks you to recheck.
The older VM provisioner remains available; native tests prefer the pinned local
tools and fall back to that VM's existing tool paths when local tools are absent.
Full, exhaustive, and explicit XCTest selections run the shared portable preflight
before building the app tests. This also prepares the native `test-interface` helper;
a missing or changed helper invalidates the cached pass. Fast checks omit this gate.
Short-lived Unix-socket fixtures use the Mac's private temporary directory when the
checkout path exceeds socket limits; their existing teardown removes these fixtures.
Codex fixtures disable the managed updater and stop their owned package processes
before removing downloaded package copies. Failure logs and session files stay available.
The XCTest runner audits fixture homes registered during that invocation and fails on
leftover managed processes or package directories; see `build/TestFixtureResources.json`.

### `run.sh`

Prepares dependencies offline, regenerates the Xcode project, and invokes `xcode.py`.
No test selectors means **fast checks only**. Use `--suite full` for full correctness
validation or `--suite exhaustive` for the complete live matrix. All three entry
points (`run.sh`, `xcode.py`, and `vm.py test`) share the case manifest in
`test/suites.json`; new unclassified cases remain in full and exhaustive. Cases marked
`disabled` there run in no suite, only when selected explicitly.
Full uses detailed plain-local agent behavior and focused Codex/Claude/Pi transport
checks; exhaustive also retains the original detailed live matrix and 20-cycle
reconnect stress repetition. Security, reattachment, host-isolation and platform
regressions remain full. The case-level selections are recorded in [suites.json](suites.json).

A case belongs in fast only if it needs no desktop focus, live agent or SSH host, and also does none of these:
reaches `SSHRustTestResources.protocolBinary()` or `localHelper()` (the debug Rust helper is built by the portable
preflight, which fast runs skip); creates `UserDefaults(suiteName:)` (it writes a plist into the real
`~/Library/Preferences`; the default stores are safe, since `DISPATCH_TESTING=1` makes `UserDefaults.app` nil and
`Home.url` a temporary folder); proves that something did *not* happen with a fixed sleep, or asserts inside a real
wall-clock window; calls `TerminalRuntime.shared.start()`. Local python3 fixture peers over pipes are fine.

Accepts short class/case names, fully qualified identifiers, repeatable `--skip`,
and `--recheck`. `--list` prints the selected suite, count, cases, and exclusions
without starting dependencies or tests. Explicit selectors and `--failed` cannot
be combined with `--suite`.

```sh
bash test/run.sh                    # Fast checks only
bash test/run.sh --suite full
bash test/run.sh --suite exhaustive --list
bash test/run.sh ChatTests TmuxIntegrationTests
bash test/run.sh ChatTests/testOptimisticFailureResetAndCommands --recheck
bash test/run.sh --skip DispatchTests/SSHLinuxIntegrationTests
```

`--skip` excludes only the named selection; it does not automatically exclude every
test requiring a Linux host. Use explicit classes or the VM runner's environment setup.

Benchmarks remain opt-in. `--benchmarks` (or `DISPATCH_TEST_BENCHMARKS=1`)
without a suite implies `full`; it cannot be combined with `--suite fast`.
An explicit class/case selector selects exactly those tests, including benchmarks;
`DispatchTests` explicitly selects the whole target. `scripts/benchmark.py` selects
measurement classes explicitly and is unaffected.

Native picker walkthroughs retain endpoint startup, SSH setup, agent readiness,
scenario, and awaited teardown timings in `build/chat-walkthrough-validation/`;
the VM runner collects these alongside `TestTimings.json`.

```sh
bash test/run.sh --benchmarks
bash test/run.sh UIBenchmarkTests
```

For Linux SSH tests driven from this Mac, place the connection profile in
`build/linux-ssh.json` (and `build/host-linux-ssh.json` for host-detection tests).
Each profile contains `destination`, an `options` array of SSH arguments, and the
existing absolute guest paths for `codex`, `claude`, `pi`, and `supportedTmux` as
needed by the selected tests. Use a dedicated test SSH target. The existing
`/Users/admin/dispatch-tests/` profiles remain the fallback for macOS VM runners.
Host-detection profiles can optionally specify `distribution` and `label` for a
different Linux distribution; the defaults remain `ubuntu` and `Ubuntu 26.04`.
For a user-level herdr installation, set `herdr` to its absolute executable path.
Report runs with these overrides separately from the Ubuntu VM coverage.

A profile for the Lima test VM (docs/vm_testing.md), reached through Lima's forwarded
port with Lima's own key, so nothing in the VM changes (the two files can be the same; Lima
names the guest account after yours):

```json
{"destination": "<your account>@dispatch-linux-test-server",
 "options": ["-F", "/dev/null", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes",
             "-o", "UserKnownHostsFile=<checkout>/build/linux-ssh/known_hosts", "-i", "<home>/.lima/_config/user",
             "-p", "<sshLocalPort from limactl list --json>", "-o", "HostName=127.0.0.1",
             "-o", "HostKeyAlias=dispatch-linux-test-server", "-o", "ConnectTimeout=5"],
 "codex": "/usr/local/bin/codex", "claude": "/usr/local/bin/claude", "pi": "/usr/local/bin/pi",
 "supportedTmux": "/opt/dispatch-test-tools/tmux/bin/tmux"}
```

`build/linux-ssh/known_hosts` holds `dispatch-linux-test-server` followed by the VM's
`/etc/ssh/ssh_host_ed25519_key.pub`. Paths must be absolute. While a profile exists,
`test/scrub.py` also derives needles from that VM; delete the profiles when done (the
`replays/` pre-push hook reads them too, so keep them current while pushing).

### `xcode.py`

Lower-level runner for an already prepared project. Reuses a build only when input
and product fingerprints match; always executes XCTest and rejects failed, empty,
or unexpectedly skipped results. Writes `build/TestResults.xcresult`,
`build/TestSummary.json`, `build/TestProfile.json`, `build/TestCases.json`, and
`build/TestTimings.json`. The timing report retains per-case outcomes/durations,
selected and executed identifiers, fingerprints, tool versions, stages, slowest
cases/classes, and comparison with the saved baseline. Missing, unexpected, or
repeated cases fail validation even if the summary is green. Changed selections
are reported explicitly and do not demonstrate an unchanged-suite speedup.
VM runs requiring Linux include pairing and relay cleanup in `wall_seconds` and
retain `guest_workflow_seconds` for comparison with older reports that omitted
those outer phases.

Before anything builds it refuses, and lists the lines of, sources that read machine facts directly or run processes
themselves ([replay](../docs/replay.md#writing-tests-that-replay)), and any `Dictionary(uniqueKeysWithValues:` in
`Dispatch/` without a reason on the same line (`// unique-keys: <why>`): a repeated key traps, and the app's keys often
come from a helper, a host or a transcript, so use `uniquingKeysWith:`. Test sources are not checked; `xcode.test.py`
checks `Mobile/` too.

```sh
python3 test/xcode.py ChatFormattingTests --recheck
python3 test/xcode.py --skip DispatchTests/HostLinuxIntegrationTests
```

### Focused selections

Pass class names to the shared runner. Add `--list` to inspect the selection without
building or `--recheck` to force a build check. For the dedicated desktop VM, pass
the same class names after `python3 test/vm.py test`.

```sh
# Chat discovery, routing and presentation
bash test/run.sh ChatDiscoveryTests ChatRoutingIntegrationTests \
  ChatEndToEndTests ChatPresentationTests

# Chat history
bash test/run.sh ChatHistoryTests ChatPerformanceTests ChatToolGroupingTests \
  ChatDiscoveryTests ChatEndToEndTests

# Chat formatting
bash test/run.sh ChatFormattingTests ChatToolGroupingTests \
  ChatPerformanceTests ChatEndToEndTests

# tmux protocol, sessions and integration
bash test/run.sh TmuxEdgeCaseTests TmuxChatIntegrationTests TmuxIntegrationTests

# Motion, layout and presentation
bash test/run.sh InterfaceMotionTests MainMockupPresentationTests TerminalIntegrationTests \
  ChatEndToEndTests ChatPresentationTests ChatPerformanceTests ChatHistoryTests ChatToolGroupingTests
```

### `release.py`

The full and exhaustive desktop suites also build and launch the hardened Release app outside XCTest. This checks that a window and a real terminal remain alive, then quits the owned app. It uses a temporary project-local home and keeps its log and result in `build/release-smoke/`.
Use a disposable Mac with zsh as the login shell, as for the desktop fixtures.

```sh
python3 -B test/release.py                          # --app path/to/Dispatch.app checks an existing build
```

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
- A pending privacy prompt outlives the process that raised it. Don't answer it unless that's what you're testing:
  the answer is kept for the app (`tccutil reset SystemPolicyDesktopFolder <bundle id>` clears it).

Close the Release app afterwards. A helper blocked on a prompt ignores SIGTERM and needs `kill -9`.

## macOS VM orchestration

On a new machine, follow [host preparation and first VM validation](../docs/vm_testing.md#prepare-a-new-host)
before these commands. That guide includes the required host binary paths,
guest desktop/sudo checks and recovery steps. Start with `python3 test/vm.py test ChatTests`;
the full suite also requires installed Claude Code, Pi and Node. Linux tests need
the separate [archived Linux inventory](../docs/vm_testing.md#prepare-the-linux-inventory).

### `vm.py`

`--vm NAME` is a global option and goes **before** the subcommand. The default comes
from `DISPATCH_VM`, then local inventory, then `dispatch-tests`.

- `setup`: creates/reuses the VM and prepares its tools; `--image` overrides the image.
- `rust`: copies and verifies the prepared host Rust toolchain into an existing VM.
- `test`: defaults to fast checks; accepts `--suite fast|full|exhaustive`, explicit classes/cases, `--list`, `--skip`, `--recheck`, `--failed`, and `--shards auto|1|2` (default `auto`: two VMs only when a shard VM exists, host memory allows it and it saves time; see [parallel VM shards](../docs/vm_testing.md#parallel-vm-shards)). Tests run this Mac's Debug build-for-testing (built once per run, reused when unchanged) copied into each guest; `--guest-build` builds in each guest with its Xcode instead. Each run first copies the tree's sources into the guest (`SOURCES` in `vm.py`: `Dispatch`, `DispatchTests`, `Mobile`, `Packages`, `helper`, `Vendor`, `ThirdPartyLicenses`, `scripts`, `test`, `extras`, the project specs and `build.sh`; `Mobile` only so that no stale copy stays there, since the guest builds no iPhone app) and `replays/` when the host has one.
- `linux`: pairs an archived Linux SSH server with the macOS client.
- `clone-shard`: clones the prepared VM as the second VM for sharded tests (briefly stops the VM; refuses hosts without memory for both; `--shard-vm NAME` overrides `NAME-2`).
- `stop`: stops the VM and releases its resources.

```sh
python3 test/vm.py --vm dispatch-tests setup
python3 test/vm.py --vm dispatch-tests setup --image YOUR_PINNED_TART_IMAGE
python3 test/vm.py --vm dispatch-tests rust
python3 test/vm.py --vm dispatch-tests test                # Fast checks only
python3 test/vm.py --vm dispatch-tests test --suite full
python3 test/vm.py --vm dispatch-tests test SSHTransportTests --recheck
python3 test/vm.py --vm dispatch-tests test --failed RUN_ID
python3 test/vm.py --vm dispatch-tests stop
```

For an explicitly XCTest-only rerun, set `DISPATCH_TEST_SKIP_PREFLIGHT=1` to
skip the portable Rust, protocol, and tmux checks. This does not skip the build
or the desktop checks, and does not establish portable-helper coverage.

Replace `RUN_ID` with an existing run under `build/vm-tests/`; `--failed` also accepts
a run directory or `TestSummary.json`. It cannot be combined with explicit selectors or `--suite`.
Each run retains results under `build/vm-tests/<timestamp>/` and timing profiles under
`tmp/profiling/test-runs/`. The VM stays running after tests.

Linux pairing accepts `--server`, `--agent codex|claude|pi`, and existing absolute
guest executable paths via `--codex`, `--claude`, `--pi`, and `--tmux`. Substitute the
installed paths below. Pairing changes the dedicated test server's authorized keys
and the client's test connection configuration; it does not install agent tools.

```sh
python3 test/vm.py linux --server dispatch-rust-ssh-validation \
  --agent codex --codex /absolute/guest/path/to/codex --tmux /absolute/guest/path/to/tmux
python3 test/vm.py test SSHLinuxIntegrationTests
python3 test/vm.py linux --server dispatch-rust-ssh-validation \
  --agent pi --pi /absolute/guest/path/to/pi --tmux /absolute/guest/path/to/tmux
```

### `vm-guest.sh`

Internal macOS guest entry point, normally invoked by `vm.py`. Requires the prepared
`admin` desktop. Clears previous guest result/audit/validation artifacts, checks the
desktop for full/explicit runs, and forwards selection to `xcode.py`, which runs
the shared portable preflight outside fast coverage. Fast runs do not synchronize agent CLIs or
start Linux. Full/exhaustive Linux coverage requires a configured test server;
missing dependencies do not silently exclude selected cases.

```sh
# Inside the prepared macOS test VM only:
cd /Users/admin/dispatch-tests/workspace
bash test/vm-guest.sh ChatTests --recheck
```

### `host-linux.py`

Runs host-detection XCTest against a separate Linux SSH instance. Accepts `--vm`
(default `dispatch-tests`) and `--server` (default `dispatch-host-detection-tests`).
Prepares the test SSH connection and invokes the macOS runner.

```sh
python3 test/host-linux.py --vm dispatch-tests --server dispatch-host-detection-tests
```

## Portable helper and shell tests

### `contrast.swift`

Executes the production Oklab correction and bounded cache on a Metal GPU, with
an independent Double-precision color oracle. Checks contrast, hue, gamut, alpha,
unchanged readable colors, cache hits, saturation, and reset. No desktop focus
is needed; a Metal device is required. The algorithm and cache are documented in [`Shaders.swift`](../Vendor/Term/Sources/TermApple/Shaders.swift).

```sh
xcrun swift test/contrast.swift
```

### Hostile values and seeded tests

These feed what a compromised host's helper, or a program in a terminal, could send, made from a fixed seed
(xorshift64*): integers at their edges (0, 1, the type's maximum, powers of two and one either side), empty and very
long strings and lists, repeated ids, and in the Rust ones also malformed, cut and bit-flipped input. The same seed
gives the same cases every run, and a failure names its seed, case and step, so it repeats exactly.

- **The hostile host** (`helper/bin/src/parts/ssh.fixture.test.rs`, six tests named `a_hostile_hosts_…`): every
  notification kind and every command result kind the schema has (`api::SCHEMA`, iterated, so a kind added later is
  covered), sent by a host on route 8 beside an honest host on route 7: values the schema's shapes allow, counts that
  do not match their data, unknown tags, values naming objects and routes it was not given, answers to calls never
  asked, truncated and bit-flipped encodings and floods of 256. After every batch it asserts that the helper's loop
  neither failed nor panicked, that route 0 and the honest host still answer, that the hostile route answers or ended
  with a reason, that the relay's tables stay small, and that everything the app heard from the hostile host passes
  the helper's own checks (`hosted_notify`, `hosted_result`). It needs the `local` feature (the default). A default run sends one batch per kind from one seed and takes a few
  seconds; `DISPATCH_HOSTILE_SEEDS=<n>` runs every batch for n seeds (minutes). One of the tests sends mux, pty and
  files states as the pieces a UDP link carries (a root and chunks, some lost or repeated).
- **Seeded streams.** The tmux control stream (`helper/multiplexers/src/tmux/fuzz.test.rs`: valid and broken
  `%begin`/`%end` blocks, notifications, layouts and ids, following and driving: no panic, nodes and buffers within
  their caps), the terminal (`helper/term/src/fuzz.test.rs`: every escape-sequence family, kitty graphics and
  clipboard, cut sequences, wide text, with resizes: no panic, replies, scrollback, images and events within their
  budgets, a consistent snapshot), JSON (`helper/protocol/codegen/src/json.test.rs`: nesting past the 512 limit is an
  error on a 2 MiB stack, never an overflow; random documents read back) and transcripts
  (`helper/bin/src/parts/chat/overview.test.rs` `random_transcripts_never_panic_and_state_times_in_range`: Claude,
  Codex and Pi lines at their edges, read on a 2 MiB stack, with every time in the range a receiving helper takes).
- **The apps' consumers** (`DispatchTests/HostileValues.swift`, the generator, and `HostileValueTests.swift`, both
  compiled into the Mac and the iPhone tests; `HostileMacValueTests.swift`; `Mobile/Tests/HostileMobileValueTests.swift`):
  multiplexer trees, terminal states and history, diff text, git states, logs and listings, chat values and records,
  statistics, fed through the apps' real decoding and model code (`HelperWorkspace.heard`, `MobileWorkspace.apply`, the
  transcript, the graph layout). A case logs its seed and index before it runs, so a trap, which ends the test
  process, names the case that made it. They are in the fast suites.

```sh
cd helper && cargo test --offline -p dispatch-helper --lib a_hostile_hosts
cd helper && cargo test --offline -p dispatch-helper --lib random_transcripts
cd helper && cargo test --offline -p dispatch-protocol-mux --lib random_control_streams
cd helper && cargo test --offline -p dispatch-protocol-term --lib random_terminal_input
cd helper && cargo test --offline -p dispatch-protocol-codegen --lib json
python3 test/vm.py --vm <vm> test HostileValueTests HostileMacValueTests
test/run.sh --platform ios HostileValueTests HostileMobileValueTests
```

A plain `cargo test` in `helper` tests only the workspace's default member (`bin`, `dispatch-helper`): name the other
crates with `-p` (or use `--workspace`).

### Helper Rust suites

```sh
cd helper && cargo test --offline --features dispatch-helper/capture --no-fail-fast   # dispatch-helper: lib and its test binaries
cd helper && cargo test --offline --workspace --no-fail-fast                          # every crate
```

They need the pinned tools in `build/test-tools` (`python3 scripts/setup-test-tools.py`; a worktree copies them, below)
and, on a Mac, `/usr/bin/cc` (the process tests build stand-in agents with it). `interop`'s live tests compare with
stock mosh (`mosh-client`, `mosh-server`) and need `script` and, for one case, `setsid`, found on the run's PATH (a
Mac's Homebrew mosh counts); without one a test prints `NAME: skipped, needs PROGRAM` and passes. Tests that need
what only Linux has (strace, `/proc`, namespaces) or a real agent are ignored with their reason in the output
(`ignored, …`); `--include-ignored` runs them. Why some tests do things differently on a Mac: helper/bin/README.md, Tests.

## Agent chat fixtures

Fixtures run the real installed agent CLIs against a deterministic loopback model: no API key, inherited credentials removed, and personal config untouched. They are not a network firewall. Use new or empty `--keep` directories; optional CLI-path flags override PATH discovery. Provenance: [Fixtures/README.md](../DispatchTests/Fixtures/README.md).

```sh
python3 test/codex-chat.py --keep /tmp/new-results          # empty dir; --codex PATH for another CLI
python3 scripts/codex_fixture.py serve --no-hooks --state /tmp/demo   # manual; run the printed launch command
#   launch --codex-arg=-c --codex-arg='model="m"' ...   passes options on to the Codex TUI
python3 scripts/seed-codex-history.py --state /tmp/demo --turns 60   # then serve + launch --resume SESSION_ID
```

### Offline Codex scrolling fixture

`python3 scripts/offline-codex-demo.py serve`, then `... resume` in a Dispatch terminal after "History ready". The first run creates 120 real turns in `offline-chat-state/`. `--state`, `--turns`, and `--paragraphs` change the dataset, and size options apply only at creation. This exercises local rendering, not SSH. Profiling: [benchmarks](../docs/benchmarks.md#chat-rendering).

### Claude and Pi Messages fixture

```sh
python3 scripts/claude_fixture.py serve                # state /tmp/dispatch-claude-demo; --port, --delay
python3 scripts/claude_fixture.py launch [--integration] [--hooks] [--api-key-helper] [--resume UUID]
python3 scripts/pi_fixture.py [--session ID] [--pi PATH]
```

Prompt keywords combine: `thinking`, `tool`, `permission tool`, `question`/`multiple questions`, `formatting`/`long`; anything else echoes. Claude runs with an isolated `CLAUDE_CONFIG_DIR` (with `--api-key-helper`, its settings' `apiKeyHelper` prints the dummy key from `FIXTURE_CLAUDE_KEY` instead of `ANTHROPIC_API_KEY`, and `requests.jsonl` marks such requests `"auth": "helper"`), and Pi with `STATE/pi-home` and only `bash`. Focused checks: `test/claude-chat.py [--endpoint-only]`, `test/pi-chat.py`, `test/pi-bridge.py`, each with a fresh `--keep tmp/profiling/...`. Pi RPC waits for `agent_settled`, not `agent_end`.

### Antigravity (agy) Gemini fixture

The pinned macOS CLI is installed as `agy` like Google's installer does. A symlink to the archive's
`antigravity` executable alone leaves the process named `antigravity`, so discovery misses it.
After test setup, run the desktop composer and approval test in the VM or the focused Rust tests.

```sh
python3 test/vm.py test --live ChatEndToEndTests/testAntigravityChatSendsAndApprovesThroughTerminal
(cd helper && cargo test --offline -p dispatch-helper --lib agy)
```

```sh
python3 scripts/agy_fixture.py serve                   # state /tmp/dispatch-agy-demo; --port, --delay
python3 scripts/agy_fixture.py launch [--agy PATH] [--home DIR] [-- agy args...]
```

Prompt keywords are case-sensitive substrings of the newest `<USER_REQUEST>`: `thinking` (a thought part first), `tool` (`run_command` `echo fixture-tool-ran`), `parallel` (two commands), `question` (`ask_question`, Red/Blue), `write file` (`write_file` of `work/fixture-written.txt`), `slow` (30 one-second ticks, stops when the client disconnects), `long`, `error 429`/`error 500`, and `empty`. Anything else echoes `Antigravity fixture reply: <prompt>` word by word. After a tool the reply is `The tool finished.`, plus `Answers received: A1: Red` after a question. A `FIXTURE_BARRIER_<hex>` prompt (see `model-fixtures.py` below) holds only the request that opens the turn, not its tool follow-ups. agy retries an empty reply at once, forever, so `empty` answers normally after 20 empty replies to the same prompt. It retries 429 with backoff (9 attempts), so cancel that turn with Escape.

`launch` waits for the server's `/health`, then seeds `STATE/agy-home` (agy's `HOME`) and keeps any other keys, such as installed hooks. `settings.json` gets `"modelProvider": "gemini"` and `STATE/work` in `trustedWorkspaces`, and `cache/onboarding.json` gets the onboarding flags. agy silently ignores a settings file that doesn't parse and falls back to Google sign-in, which can open a browser. So `launch` refuses to start agy unless the file parses and selects `gemini`. agy runs in `STATE/work` with a minimal environment: `PATH`, terminal, locale, `TMUX*` and `DISPATCH_*` only, with `HOME` and `TMPDIR` inside the state. It also gets the dummy `GEMINI_API_KEY` and a `GOOGLE_GEMINI_BASE_URL` pointing at the fixture. The fixture is also agy's `HTTP(S)_PROXY`: it answers every `CONNECT` and proxied request with 403 and logs the target. agy's updater, `play.googleapis.com` telemetry, gstatic and GitHub requests end there. `requests.jsonl` has one line per request with a `kind` (`post`, `get`, `connect`). Model calls also record `model`, `method`, `request` (the prompt), `after_tool`, `scenario`, the tool names and `contents`. Each new conversation also sends a tool-less title request (`scenario` `title`).

### Native Chat validation

Batch the relevant classes in one `vm.py test` run: Chat\* (discovery, drafts, queue, side, patch, presentation), Claude\*/HookTransport, Pi\*, and the SSH reconnect/recovery/lifetime classes. For remote Claude/Pi, pair with `--agent` and run `SSHClaudeIntegrationTests SSHLinuxClaudeIntegrationTests` or the Pi equivalents. Coverage is ARM64 only, so Intel macOS and Linux x86-64 agents are untested.

### Process statistics checks

The helper's `plugins/stats` tests (`cargo test` in `helper`) cover the native collectors. The live checks are `SSHProcessStatisticsIntegrationTests` (macOS cases in the VM). The Linux case reads `/tmp/dispatch-stats-linux.json` (`destination`, `options`) on the XCTest host and must not use a preconfigured ControlMaster.

### UI checks

For motion/layout changes, run `InterfaceMotionTests UIWalkthroughTests SplitSizingTests SettingsSynchronizationTests TerminalIntegrationTests`. Then check by hand: rapid sidebar reversal, divider restore, full screen, and Reduce Motion.

### `model-fixtures.py`

Checks request-specific barriers for both local model endpoints: independent
releases, cancellation, disconnects, late release, timeouts, duplicate markers,
and graceful process shutdown. Also checks the shell FIFO readiness/release
barrier. Uses temporary localhost HTTP listeners and disposable files; no agent
CLI or desktop is required.

```sh
python3 test/model-fixtures.py -v
```

A prompt beginning with `FIXTURE_BARRIER_<32 lowercase hex digits>` waits for
`barriers/<id>/release` after publishing `accepted.json`. `completed.json` records
`delivered`, `cancelled`, `disconnected`, `timed_out`, or `failed`; `completions.jsonl`
retains request outcomes. Reusing an ID is an error. These endpoint records do not
prove application completion: the native revocation tests also observe the real
agent's completed turn and drain tracked app callbacks before checking delivery.

### `codex-chat.py`

Checks the real Codex CLI against the local Responses fixture. Options: `--codex`, `--keep`.

```sh
python3 test/codex-chat.py --codex /absolute/path/to/codex --keep tmp/codex-chat-example
```

### `claude-chat.py`

Checks fixture HTTP behavior and real Claude sessions. Options: `--claude`, `--keep`,
and `--endpoint-only` to run the fixture checks without Claude installed.

```sh
python3 test/claude-chat.py --endpoint-only
python3 test/claude-chat.py --claude /absolute/path/to/claude --keep tmp/claude-chat-example
```

### `pi-chat.py`

Checks real Pi JSON and RPC sessions. Options: `--pi`, `--keep`.

```sh
python3 test/pi-chat.py --pi /absolute/path/to/pi --keep tmp/pi-chat-example
```

### `pi-bridge.py`

Exercises the bundled bridge inside an isolated interactive Pi PTY. Accepts `--pi`;
`--keep` is required and retains the terminal transcript and fixture artifacts.

```sh
python3 test/pi-bridge.py --pi /absolute/path/to/pi --keep tmp/pi-bridge-example
```

## Runner checks and shared utilities

### `setup.py`

Offline tests for project-local build tools: pinned archive provisioning and reuse,
checksum rejection, interrupted download cleanup, archive containment, version and
override validation, offline refusal, one combined confirmation, decline/EOF
cancellation, and scoped child approval. Synthetic archives exercise the real
download verification and extraction paths; external downloads are mocked.
Rust tests reject altered manifests and
archives before extraction. These tests never contact upstream servers or build
the app.

Launcher checks also verify that Python does not write bytecode to an external
cache prefix.

Launcher checks cover production flag aliases, configuration overrides, compact
output and retained logs, visible setup prompts, failure handling, and cancellation
of build children without restarting the app.

```sh
python3 test/setup.py -v
```

### `benchmark.py`

Fast unit tests for benchmark reporting, comparison compatibility, and result adapters.
This is not the performance runner; actual measurements use `scripts/benchmark.py`.

```sh
python3 test/benchmark.py -v
```

### `vm-runner.py`

Fast unit tests for test selection, build/preflight caches, source synchronization,
and VM orchestration using temporary fixtures and mocked external commands. Does not
start a VM or build the app.

```sh
python3 test/vm-runner.py -v
```

### `quality-metrics.py`

Checks workspace-writer and collection counting, Swift initializer parsing, and Rust
byte-literal/test-module normalization. Requires Python and `lizard==1.24.0`; uses
temporary fixtures and does not build the app.

```sh
python3 test/quality-metrics.py -v
```

### `profile.py`

Timing wrapper: `python3 test/profile.py OUTPUT_JSON STAGE COMMAND [ARG ...]`.
Appends a stage to an existing timing report, records elapsed time/status, and propagates
a failed command's exit code. Also exposes the `Profile` class used by the runners.

```sh
python3 test/profile.py build/example-profile.json runner-check python3 test/benchmark.py
```

### `environment.py`

Import-only loader for optional `build/test-environment.json`, a local string-to-string
mapping. Supported consumers use `macos_vm`, `manual_ssh_vm`, `linux_test_vm`,
`linux_image`, `linux_herdr`, `linux_udp` (the Linux VM's UDP lane, [vm_testing](../docs/vm_testing.md#pair-and-validate)),
and `test_timeout` (`DISPATCH_TEST_TIMEOUT`). The configuration stays ignored and off guests.

```sh
PYTHONPATH=test python3 -c 'from environment import load; print(load().get("macos_vm", "dispatch-tests"))'
```

### `selection.py`

Import-only helpers normalize XCTest identifiers, extract explicit failures,
discover case names, and resolve all suite/selector/exclusion decisions. The
case manifest controls classification; timings never promote a test to fast.

```sh
PYTHONPATH=test python3 -c 'from selection import normalize; print(normalize(["ChatTests", "DispatchTests/ChatTests"]))'
PYTHONPATH=test python3 -c 'from selection import failed_tests; print(failed_tests("build/TestSummary.json"))'
```

The second example requires an existing summary with failures; a passing or invalid
summary raises an error rather than selecting the entire suite.

## Writing tests

Replay rules (I/O through `System`, waits, ids, teardown) are in
[docs/replay.md](../docs/replay.md#writing-tests-that-replay). Besides those:

- **Test data is fictional.** No real names, emails, hosts, keys or GPG fingerprints, not even in comments: use
  "Sam Example <sam@example.com>", "Robin Example", `0123456789ABCDEF…`. Captures are scrubbed by needle, so a
  real value in a fixture is also a needle collision waiting to happen.
- **tmux always gets its own socket.** Shells started from an agent or a terminal inherit the user's `$TMUX`, and a
  tmux client uses the socket named there unless `-S`/`-L` is given: `TMUX_TMPDIR` is no isolation while `$TMUX` is
  set. Fixtures run `env -u TMUX tmux -S <private socket> …`. Never run a bare `tmux kill-server`, and never
  `pkill`/`killall` tmux, herdr, ssh or sshd: end only the pids the fixture started and recorded. The helper already
  strips `TMUX` and passes `-S` (`helper/bin/src/native/tmux/find.rs`).
- **Typing into an agent over SSH.** A command and its Return sent as one burst arrive as a paste, and agents do not
  submit a paste. Type the command, wait until the screen echoes it, then press Return.
- **Tests live in the test home.** Every terminal and agent a test starts gets the run's test home as HOME (`System.home`), and a new tab's shell is a login shell without login(1): no "Last login" line, no write to the account's login records. A test that must look at the account's own files names them through `System.machine.home` (the runner's `account` link). `AppFilesTests` checks both, the helper's `native.rs` `logs_in` and `System.Machine.launch` are where they are decided.
- **Long lines into a starting shell.** A window's first output (an SSH login's "Last login: …") shows before its login shell reads
  anything, and until the shell's line editor runs the tty takes a typed line in canonical mode, at most 1024 bytes
  (MAX_CANON): the rest of a longer line is dropped, its Return too, and the command never runs. Type such a line after
  `TerminalTestSupport.settle(terminal, prompt: true)`.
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
apps also copy `build/mobile-ssh` (the XCFramework *and* its `target`; `Mobile/Transport/Frameworks` links there, and
without `target` the next simulator build recreates the framework with one slice). Keep worktrees outside `/tmp`: a
`/tmp` vs `/private/tmp` executable path fails SSH consent's origin check in every SSH-login test. A worktree has no
`replays/`, so it runs everything live and the build's corpus check only warns.

`test/xcode.py` always uses `/tmp/dt-journal` and points its `checkout` link at the tree that ran last, so two
checkouts running tests at once break each other ("…/dt-journal/checkout/… couldn't be opened"). Run one at a
time (for example `until mkdir /tmp/dispatch-main.lock 2>/dev/null; do sleep 15; done; …; rmdir /tmp/dispatch-main.lock`).
`test/vm.py` syncs the tree it runs from, uncommitted edits included, so hold the same lock around VM runs when
several checkouts share the VMs, and check another session's work from a worktree of HEAD plus only your files (its
uncommitted SSH changes fail SSH replays with `open.command lifetime` mismatches).

Baselines ("did this fail before my change?") are built in a worktree of the commit in question, never by reverting
files in a shared tree for a while: a commit made meanwhile would capture the reverted state. In scripts that set up a
scratch tree, `cd <tree> || exit 1` on its own line and use absolute paths for `rm`, `cp` and `mv`: a failed
`git worktree add` or `cd` otherwise retargets every relative path at the main tree (that once deleted `replays/`).

`git worktree remove` deletes the worktree's ignored `build/` too: copy screenshots and reports out first. Agents in parallel trees share the simulators' recording service, so `pkill -f recordVideo` from one cuts another's recording; stop only the pid you started.

Merging branches made in parallel worktrees: `Dispatch.xcodeproj/project.pbxproj` (and
`DispatchMobile.xcodeproj/project.pbxproj`) conflicts every time (take either side, then
`python3 scripts/generate-project.py`); `test/suites.json` conflicts on neighbouring additions (union the
`cases`, keeping the base order); two branches that each added the next replay migration need one renumbered (the
ledger keeps the first). A patch adding protocol fields carries its new inheriting definitions under
`helper/protocol/messages/api/` and the matching generated Swift and Rust output; previous versions stay unchanged.

## Troubleshooting

| Symptom | Cause and fix |
| --- | --- |
| Build fails only at `CodeSign Dispatch.app`: "bundle format unrecognized … In subcomponent: …/PlugIns/DispatchTests.xctest" | An interrupted test run left an empty `DispatchTests.xctest` skeleton in the Debug app. Remove that folder (it holds no files) and build again. The full log is under `build/logs/`; it has no `error:` line. |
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
| One sharded iPhone lane reports `0 cases, exit=65` and its log has `Exception raised during test suite construction: … _collectTestInvocationDescriptorsForClassHierarchyIntoDictionary: unrecognized selector` | That lane's shard simulator (`Dispatch Shard N (…)`, made by `test/ios.py`) holds stale state. Erase it while shut down (`xcrun simctl erase <udid>`); the next run uses it again. The other lanes' results stand. |
| `xcodebuild test` of `DispatchMobileUITests` never returns after the result | It hangs archiving logs: bound it (`perl -e 'alarm 595; exec @ARGV' xcodebuild …`); the test's own result line counts. The xcresult's attachments (`xcrun xcresulttool export attachments`) include a screen recording, more reliable than hierarchy dumps, which list views hidden under a sheet. |

## Capture and replay runs

Tests replay their recorded I/O by default and run live when nothing is recorded for them:

```sh
python3 test/xcode.py DispatchTests/ChatTests                      # replay where replays/ has a journal, live otherwise
python3 test/xcode.py --capture DispatchTests/ChatTests           # record live tests in build/captures, store the passed ones
python3 test/xcode.py --capture --live DispatchTests/ChatTests    # record every test
python3 test/xcode.py --replay DispatchTests/ChatTests            # replay only the journals in build/captures
```

The corpus in `replays/` is a separate git repository, ignored here; without it only `--live` runs.
The workflows, the corpus, the build's corpus check and the `capture` tool
(inspect, grep, check, store, prune) are in [docs/replay.md](../docs/replay.md).

Collection regression checks use an existing real native capture:

```sh
TMPDIR="$PWD/build/capture-tests" DISPATCH_CAPTURE_TEST_SOURCE=/path/to/helper-capture.rpl.zst \
  python3 test/capture.test.py
```

Create the project-local temporary directory first. No live helper or network is
needed for this transfer check.
