# Latency of the helper's local echo

Measures typing, over ssh or UDP, from one capture of the helper's terminal client.

- Build the helper with `--features capture` and run the bed with `--record`. Each participant writes
  `records/CELL/frontend-N/frontend-PID.rpl.zst`; the bed lets that process finish before removing its namespace.
- Build this tool with `cargo build --offline --manifest-path helper/bed/latency/Cargo.toml --target-dir
  /absolute/build/directory`.
- Run `dispatch-protocol-bed-latency FILE [expanded-limit-bytes]`. It prints one JSON object, only after checking the
  complete recording. The default expanded limit is 64 MiB. `--inspect FILE` prints the capture instead.

## The metric: `helper_prediction`, per input batch, in nanoseconds

- `keypress_to_drawn_ns`: terminal input read to the first completed terminal write containing the new typed prefix.
- `keypress_to_predicted_glyph_ns`: that drawing, only when it precedes every matching authoritative frame received
  from the host.
- `keypress_to_confirmed_ns`: terminal input read to a matching authoritative frame whose own completed-input
  checkpoint includes this call.
- `keypress_record`, `input_record`, `drawn_record` and `confirmed_record` identify the evidence. `keypress_clock_ns`
  counts from the journal's start. Call ids are opaque, zero included; the observed input order gives their sequence.
- Null means unobserved or unavailable, never zero latency. Controls and nonliteral input have status `nonliteral`;
  missing input reads have status `keypress-unavailable`. A recording of the link alone returns `available:false`.

## What it does and does not measure

- Both transports use the same client journal, and no remote clock is subtracted from a client clock.
- A queued render, a command result, a transport acknowledgment or matching text without a completed-input checkpoint
  cannot confirm a key. A short write inside synchronized output counts only once the render ends.
- Drawing ends at the terminal write. The bed's own `latencies` end at its screen observation and include its polling
  delay: use those to compare with stock mosh. Neither claims physical display presentation.
- It measures literal typing by an increasing prefix, trailing spaces by the cursor. A paste or a coalesced read is
  one batch, and an editing control ends a prefix. It does not attribute input to concurrent writers.

Tests: `cargo test --offline --manifest-path helper/bed/latency/Cargo.toml --target-dir /absolute/build/directory`.
