# Captures

A capture is one file of what one process read and wrote, for replay and for debugging. This crate
(`dispatch-protocol-captures`) writes, reads, inspects, masks and rewrites them. The workflows (record, replay, scrub,
the corpus) are in [docs/replay.md](../../docs/replay.md). Format details are documented at the top of `src/lib.rs`
and `trace/src/trace.rs`.

## Format

- **Container** (`trace/`): zstd around length-prefixed frames: a header, one record per I/O row, a footer that counts
  the records. A file is whole only with its footer and zstd's checksum. Each record is flushed as it completes, so a
  killed process leaves a readable prefix and the reader says `capture cut after record N`. Flushing does not `fsync`:
  a power loss can lose more.
- **Streams.** A file holds one or more named streams, ordered by one clock (nanoseconds since the capture started). A
  stream's `Open` names its kind: frames (whole size-prefixed `Envelope`s), bytes, datagrams (each with its peer
  address and traffic class), an old engine's calls, or records (a helper part's own operations with what came back:
  `helper/bin/src/tape.rs`).
- **Records.** `section` is the stream; `op` is `open`, `read`, `write`, `record` or `close` (`read.masked` and
  `write.masked` when the row holds secret markers); `error` is the protocol's `ErrorCode`.
- **No version.** The header's wire version is 0. Protocol versions only append, so a value recorded before a field
  existed reads with that field's default and compares equal (`Expected::matches`). A capture with another wire
  version in its header is refused as `an old capture`.
- Reading expands at most `LIMIT` (4 GiB) unless the caller asks for less.

## Helper link recording

- Only a helper built with the `capture` feature records, and only with `DISPATCH_CAPTURE` set to a path pattern. The
  files go beside that path, created new with mode 0600:
  - `link-<pid>-<n>.rpl.zst`: the app's link, each envelope read or written, one record each. `<n>` counts the
    process's links from 0. The app's own journal rows are its `system.*` calls on this link, so `link-<pid>-0` is
    what the app's replay needs;
  - `reactor-<pid>-<n>.rpl.zst`: each pass of the helper's loop with its input, output and tape, which a helper replay
    needs;
  - `frontend-<pid>.rpl.zst`: a `dispatch-helper ssh` or pane login's host frames and terminal bytes;
  - `udp-<pid>.rpl.zst` (a UDP server) and `udp-<pid>-<port>.rpl.zst` (its viewer): the datagrams as they went and
    came, and the envelopes in them.
- A name already taken gets the next free `-<n>`: an exec keeps its process id.
- Written frames are recorded as they leave the priority queue, not when the system wrote them.
- A recording that fails says `capture invalid: …` on standard error and stops; the program goes on, and the file has
  no footer. Capturing costs time: writing and compression are synchronous.

## Secret fields

- A message field may declare `"secret": true` in the protocol definitions. That changes capture only, never the wire.
  A later version may add the mark, or lift it from a value found public.
- A secret value is stored as an empty value and a marker, an empty secret too. Neither its bytes nor its length are
  in the file: every enclosing length is computed again. Whether an optional secret is present, and how many a list
  holds, stays visible.
- The row's arguments hold the masking plan. Replay applies it to what the program sends: a marker matches any value,
  while public data and shape must match. A recorded secret given back to a replay is empty.
- **Unknown or malformed fields stop the recording** ("recording refused unknown or malformed fields"): a recorder
  cannot tell whether a field it does not know is secret.
- This covers frames only. Bytes, datagrams and records streams are stored as they were: scrub captures before sharing
  them.

## Reading a capture

`dispatch-helper capture` ([docs/replay.md](../../docs/replay.md#the-capture-tool)) is the usual tool. This crate also
builds a reader without the helper:

```sh
cargo build --offline --manifest-path helper/captures/Cargo.toml --no-default-features --features reader --bin capture --target-dir "$BUILD"
"$BUILD/debug/capture" FILE            # one line per record: nanoseconds, in or out, stream, route, call, command, value
"$BUILD/debug/capture" --check FILE    # layer, wire version, record count, complete or the error, as JSON
"$BUILD/debug/capture" --expand FILE   # the decompressed bytes
"$BUILD/debug/capture" --latency FILE  # each call's and typed input's time to its answer, as JSON lines
```

- A last argument sets the expanded-size limit. An incomplete or invalid file exits with an error.
- Command names and decoders are generated from the protocol definitions. What the build does not know prints as raw
  bytes, `unknown, reader older than capture`.
- Standard error names the build's definitions: `capture: built definitions sha256=…`, over every file in
  `messages/api` and `messages/versions`.
- `--latency` counts an input as answered when its literal text newly shows on the same terminal; other inputs stay
  unmeasured. It is not a measure of what was drawn.
- `capture-edit SOURCE DEST RECORD BYTE [--apply]` flips one bit of a recorded write and rewrites the file whole, to
  check that a replay notices. Without `--apply` it only validates.

`latency.py NEW OLD --reader BUILD/capture --old-reader OLD_HELPER` compares two capture trees and reports calls more
than 10% slower. It needs, as `--old-reader`, a helper whose `capture inspect` prints the older format that starts
with a `Native` or `App` header line; this helper's tool does not print it.

`store.py select RUN SELECTED [--apply]` copies a capture run's passed cases, unchanged, into a new folder with a
manifest and `SHA256SUMS`. It needs only Python and a run folder holding `tests.json` and `cases.jsonl`
(`build/captures`). It scrubs nothing: a selection is as private as the run. `helper/replay`'s scripts import it.

## The mosh recorder

`mosh` (a default feature) records a mosh client at the engine level instead of as streams: `mosh::Recorder` observes
the `ssp` client, `mosh::inspect` prints a capture and `mosh::replay` runs the engine again on the recorded clock,
without socket, cipher or wall-clock wait. `helper/interop` uses it (its `capture` feature:
`ssp --capture-replay FILE` and `ssp --capture-inspect FILE`, at most 64 MiB expanded). It is to go once that client
records its datagrams, keys and screen as streams.

- `DISPATCH_PROTOCOL_CAPTURE=<folder>` makes `Recorder::from_env` write `<pid>.rpl.zst` there.
- Stored: configuration, committed input diffs, packets' plain fields, whole screen redraws, lengths of failed
  datagrams. Not stored: session keys, encrypted or compressed packet bodies, authentication tags, chaff bytes.
  Screens and typed input are not scrubbed.
- Attach the recorder where the client is made (`Client::observed`): an event before the initial `Open`, or a second
  one, is a bug and panics. Dropping it without `finish` leaves the file invalid.

## Tests

`cargo test --offline --manifest-path helper/captures/Cargo.toml`, `python3 -B helper/captures/store.test.py` and
`latency.test.py`. `src/privacy.test.rs` uses this README and `lib.rs` as sample secrets: keep it a real text of some
kilobytes.
