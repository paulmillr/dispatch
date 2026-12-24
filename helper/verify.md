# Verifying the helper's crates

Comparisons and models that `cargo test` does not run, with their commands. Paths are relative to the Dispatch tree.
Rust tools build with `cargo --offline`; put build output outside the tree (`CARGO_TARGET_DIR=...`). The suites
themselves are in `test/README.md`, "Helper Rust suites".

## term (`helper/term`)

What is compared, and the known differences: helper/term/README.md, Validation.

### Tests

`cargo test --release --offline` in `helper/term`. `CORPUS=<dir>` adds every `*.stream` there (the replay corpus,
below) to the scanner's test: `CORPUS=<streams> cargo test --release --offline scanning`.

SHA-NI code runs only where the CPU has it: elsewhere, run the test binary under `qemu-x86_64 -cpu max`. For aarch64
on an x86-64 Linux host, build with `--no-run` and run the binary under `qemu-aarch64 -cpu max` with
`CARGO_MANIFEST_DIR=helper/term`:

```sh
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C linker=rust-lld -C linker-flavor=ld.lld" \
CC="clang --target=aarch64-unknown-linux-musl -U__musl__ -ffreestanding -nostdlibinc -isystem <Vendor/Zstd/freestanding>" \
  cargo +nightly test --release --offline --target aarch64-unknown-linux-musl --no-run
```

`CC` is for `helper/protocol/zstd`'s C: these are the helper's Linux flags, so no aarch64 libc headers are needed.

### Against upstream Ghostty (libghostty-vt)

Build libghostty-vt from a Ghostty checkout (compared at commit b58ef1d678be2747c830bc1b1e6c0a086afecf9a; offline once
its zig packages are in the zig cache):

```sh
cd <ghostty checkout>
zig build -Demit-lib-vt -Doptimize=ReleaseFast -j2 --prefix <out> --cache-dir <cache>
```

Then feed the same bytes to both terminals. After every piece it compares everything both expose, and it ends with a
count of pieces per kind of difference (`GHOSTTY_ALL=1` prints both screens at each stream's first difference):

```sh
cd helper/term
GHOSTTY_VT=<out> cargo +stable build --release --offline --manifest-path ghostty/Cargo.toml
LD_LIBRARY_PATH=<out>/lib <target>/release/dispatch-protocol-term-ghostty fixtures/   # or *.stream files, directories
```

The transcripts the tests compare this crate's with, and key encoding against libghostty-vt's encoder (prints the
events that differ):

```sh
python3 fixtures/parity.py                                  # writes fixtures/parity.stream
LD_LIBRARY_PATH=<out>/lib <target>/release/dispatch-protocol-term-ghostty parity fixtures/parity.stream > fixtures/parity.expected
LD_LIBRARY_PATH=<out>/lib <target>/release/dispatch-protocol-term-ghostty keys
python3 fixtures/kitty.py <ghostty checkout>   # writes fixtures/kitty.stream
LD_LIBRARY_PATH=<out>/lib <target>/release/dispatch-protocol-term-ghostty kitty fixtures/kitty.stream \
  fixtures/apps/pi-image.stream fixtures/claude.stream > fixtures/kitty.expected
```

Mode 12 (cursor blinking) is left out of the comparison: libghostty-vt refuses it as a reset default, so after RIS or
`CSI 0 q` it is off there while the app's default (and this crate's) is on.

Head-to-head speed, with the app's terminal (Vendor/Term) as a third when `SWIFT_TERM` names it built as a library
(Swift 6 on Linux; one module with the glue, as the app specializes its stream handler inside the module):

```sh
swiftc -O -wmo -parse-as-library -module-name Term -emit-library -o <dir>/libtermswift.so \
  Vendor/Term/Sources/Term/*.swift helper/term/ghostty/swift/Glue.swift
cd helper/term
GHOSTTY_VT=<out> cargo +stable build --release --offline --manifest-path ghostty/Cargo.toml
LD_LIBRARY_PATH=<out>/lib SWIFT_TERM=<dir>/libtermswift.so taskset -c <cpu>,<its sibling> \
  <target>/release/dispatch-protocol-term-ghostty bench fixtures/{codex,claude,seq,yes,shell,source,json}.stream
```

Pin to one physical core no other program is busy on, both of its hardware threads
(`/sys/devices/system/cpu/cpuN/topology/thread_siblings_list`): a busy sibling halves either side's speed. Build with
the release profile of helper/Cargo.toml through `CARGO_PROFILE_RELEASE_OPT_LEVEL`, `_LTO`, `_CODEGEN_UNITS` and
`_PANIC`.

### Against the reference screen

```sh
cd helper/term
cargo build --release --offline --manifest-path oracle/Cargo.toml
<target>/release/dispatch-protocol-term-oracle fixtures/
```

### Over the whole replay corpus

Extract every pty stream and herdr `terminal.frame` stream with the capture tool (a helper built with the `capture`
feature, docs/replay.md), then run either comparison on the directory:

```sh
python3 helper/term/oracle/sweep.py <helper> helper/term/fixtures/corpus.py <streams> 1000000 replays/**/*.rpl.zst
```

### Benchmarks

```sh
cd helper/term
taskset -c <cpu>,<its sibling> cargo +stable bench --offline
PROFILE=json SCROLLBACK=0 perf record <bench binary>   # one stream, many times, for a profiler (SCROLLBACK: bytes)
```

## Messages in Rust and Swift (`helper/protocol`)

The definitions are `helper/protocol/messages/api/<N>.json`. `helper/protocol/codegen` checks them and renders the
Rust `api` module and the Swift package's `Sources/DispatchWire/Api.swift`, which the build of
`helper/protocol/messages` rewrites with a warning: commit it. `versions/1.json` is the old transport's definitions,
in Rust only.

```sh
cd helper/protocol/codegen && cargo test --offline            # each file's rules and the append-only rule, every refusal
cd helper/protocol/messages && cargo test --offline           # wire, ranges, channel context, frames of every class
cd helper/protocol/swift && swift test                        # the Swift side alone
swift build -c release --product LinkTestee --scratch-path <build>
cd conformance && cargo run --release --offline -- link <build>/release/LinkTestee <work>
```

The last command tests the app's side (DispatchLink) against a Rust host over a pipe, envelopes both ways.

## Models (TLA+ and Lean)

**Stale at the last check:** `python3 helper/models.py` reports `helper/multiplexers/src/replica.tla`,
`helper/term/src/sync.tla` and `helper/term/src/sync.lean`: files they were checked against have changed since. Only
`replica.lean` is current. The other three describe an earlier version of the code until someone checks them again.

Each model lists the source files it was checked against with their sha256 (`\* source: <path> sha256 <hex>` in its
header; Lean: `-- source:`). `helper/models.py` says which are stale and exits 1 if any is. A stale model is not wrong
yet: re-read what changed, bring the model to it, run its cfgs and mutants, then `python3 helper/models.py stamp
<model>` records the new hashes.

TLA+ models are checked with TLC (`tla2tools.jar`, Java 11 or later), from the model's directory, with its state files
outside the tree (TLC also unpacks its standard modules into `java.io.tmpdir`; `-Djava.io.tmpdir=<dir>` moves them):

```sh
java -XX:+UseParallelGC -Xmx2g -cp <tla2tools.jar> tlc2.TLC -workers 2 -metadir <dir outside the tree> \
  -coverage 1 -config <cfg> <model>.tla
```

- A cfg passes with "Model checking completed. No error has been found." `-coverage 1` prints how often each action
  fired: every action fires in some cfg (the calm-phase actions only with `Live = TRUE`).
- A mutant cfg (`<model>.mutants/*.cfg`) breaks one rule. Its first line says which, and what TLC must report. Run
  each and compare:

```sh
for m in <model>.mutants/*.cfg; do head -1 "$m"; java ... -config "$m" <model>.tla | grep -E 'violated|Deadlock|No error'; done
```

- No CONSTRAINT or ACTION_CONSTRAINT anywhere; deadlock checking is on. A `Done` step lets a finished run stutter; any
  other state without a next step is reported.
- Both models have `ShownInHistory`: what the receiver shows is a state its source had, nothing stitched together from
  different moments. Each has a mutant that stitches.
- Lean files use core Lean 4 only (checked with 4.35.0), each alone: `lean <file>.lean`. Every theorem's `#print
  axioms` is in the file and lists at most propext, Classical.choice, Quot.sound; nothing in them weakens checking
  (`grep -nE 'sorry|admit|^\s*axiom|native_decide|implemented_by|unsafe|partial|opaque|#exit|set_option'` finds
  nothing).

### term (`helper/term/src/sync.tla`, `sync.lean`)

The terminal's stamping, `changes(since)`, `Replica` (`apply`, `complete`, `collect`) and a log consumer with a
cursor. Before the network calms any unit may arrive at any time, any number of times; once calm, the change set from
the replica's version arrives in order. Placements are units like rows; image bytes are not modeled.

| cfg | covers | time |
| --- | --- | --- |
| `sync.cfg` | safety: 2 + 1 rows, 3 versions, every kind of call, a log keeping 1 entry | 21 min |
| `sync.live.cfg` | as above with 1 + 1 rows, and the network calms (`Converges`) | 12 min |
| `sync.alone.cfg` | the terminal's own rules without a network: 2 + 2 rows, 6 versions | 6 min |

Properties: `ShownInHistory`, `KeysUnique` (one key, one content over the history), `CollectSafe` (a unit a later
state uses at or below version v is one state v uses: what lets `collect` drop units), `LogExact`, `LogNoSilentLoss`
(each log position delivered once, in order, or a gap the terminal dropped), `Monotone`, `Converges`.

`sync.lean` proves for every size and arrival order: a complete frame shows exactly the terminal's state at its
version (`exactness`), the replica never goes back (`step_monotone`), and, given `CollectSafe`, a whole change set
completes its frame (`run_converges`). Keys and contents are opaque, and the layers are two (a frame names layouts and
meta, a layout names rows).

### mux (`helper/multiplexers/src/replica.tla`, `replica.lean`)

The model's edits, `commit`, `changes(since)` (parents first) and `Replica`. Units arrive as in term's model.

| cfg | covers | time |
| --- | --- | --- |
| `replica.cfg` | from the root alone: 3 ids, 6 versions, every edit, the network calms | 2 min |
| `replica.tree.cfg` | from a whole tree (root > session > window > pane): 4 ids, 3 versions | 3 min |
| `replica.live.cfg` | `Converges` as a temporal property: 3 ids, 4 versions | 51 s |

Properties: `ShownInHistory`, `NoTwice`, `ModelWhole`, `KeysUnique`, `CollectSafe` (a node that left the tree comes
back at a new version), `OneResend` (once calm, one change set brings the replica to the model's tree), `Monotone`,
`Converges`.

`replica.lean`, for every size and depth: a tree the replica's walk returns from any root unit it holds is exactly the
model's tree at some version (`shown_in_history`), given one (id, version) one unit and units only from the model. A
unit is (id, version, children's (id, version)); bodies ride along.
