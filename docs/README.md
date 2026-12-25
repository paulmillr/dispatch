# Dispatch docs

For people and agents. The docs are the specs: read the one for an area before changing it, and change it along with
the behaviour.

| Area | Read |
| --- | --- |
| Build and run | [README](../README.md) |
| Mac app: ownership and invariants | [architecture](architecture.md) |
| Mac app: what the interface shows and does | [mac_ui](mac_ui.md) |
| tmux, SSH, reconnect, agent chat | [integrations](integrations.md) |
| What runs, is read, written, stored or sent on each machine | [security](security.md) |
| iPhone and iPad, Watch, dictation | [ios](ios.md), [watch](watch.md), [dictation](dictation.md) |
| Rust helper, its wire protocol | [helper/bin](../helper/bin/README.md), [protocol](../helper/protocol/messages/README.md) |
| Tests: runners, suites, worktrees, troubleshooting | [test](../test/README.md) |
| Recordings, replay, migrations, scrubbing | [replay](replay.md) |
| Test VMs (macOS, Linux) | [vm_testing](vm_testing.md) |
| Benchmarks and profiling recipes | [benchmarks](benchmarks.md) |
| Releases | [releasing](releasing.md) |
| Design mockups | [mockups](../mockups/README.md) |

## Commands

```sh
./build.sh                                 # Debug build; --run also launches, --release optimizes
python3 scripts/generate-project.py        # after adding or moving source files; commit both project.pbxproj
bash test/run.sh [Class[/testCase] ...]    # XCTest; no selector = fast suite; --platform ios for the simulator
python3 test/vm.py test Class              # desktop tests in the macOS VM (preferred: the host run takes focus)
python3 test/xcode.py --capture DispatchTests/Class/testX   # record one test; then run it with --replay
(cd helper && PATH="$PWD/../build/rust/bin:$PATH" CARGO_HOME="$PWD/../build/cargo" \
  cargo test --offline --features dispatch-helper/capture)
```

## Rules that are expensive to break

- **Recordings.** A Debug build replays the helper recordings in `replays/`, a git repository of its own, and fails on a
  mismatch. Replay first, record last: re-record only tests you changed on purpose and understand
  ([replay](replay.md)).
- **Protocol versions are frozen once an app release ships them** (`helper/protocol/messages/api/<N>.json`): a change
  is then a new, complete `<N+1>.json` that only appends. Until then it goes into the newest file
  ([how](../helper/protocol/messages/README.md#extending-the-api)).
- **App I/O and machine facts go through `System`** (`Dispatch/Helper/System.swift`), ids through `System.uuid()`, test
  waits through `TestSupport.eventually`; otherwise tests cannot replay.
- **State is sent as its newest value**, never once per change; events are never merged or dropped
  ([architecture](architecture.md#what-crosses-the-link)).
- **tmux always gets `-S <private socket>`** under `env -u TMUX`: agent shells inherit the user's `$TMUX`. Never run a
  bare `tmux kill-server`, and never `pkill` tmux, ssh or sshd.
- **Test data is fictional**: no real names, emails, hosts or keys.
- **Chat composers stay `ChatCaretTextView`/`ChatEditorTextView`**, never a SwiftUI `TextField`.
- **Files shared with the iPhone** guard Mac-only code with `#if canImport(AppKit)`; `python3 test/ios.py` checks.
- **`Dictionary(uniqueKeysWithValues:)` traps on a repeated key**: use `uniquingKeysWith:`.
- **Others work in the same checkout.** Leave their changes alone, and serialize what shares `build/`
  ([worktrees](../test/README.md#worktrees)). `tmp/` is scratch; setup needs neither sudo nor Homebrew.
