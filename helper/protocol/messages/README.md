# dispatch-protocol-messages

Dispatch's protocol messages: the parts' definitions (`api/<N>.json`, one file per version:
helper/protocol/codegen README "The parts' definitions"), the Rust `helper/protocol/codegen` generates from the newest version
(build.rs: the `api` module), the runtime the generated code stands on (`src/wire.rs`, `src/ranges.rs` for sets of
positions, `sha256`), and the Swift package's copy (`helper/protocol/swift`, `Api.swift`, rewritten by the build: Xcode never
runs cargo).

The generated Rust is declarations only: each type with `#[derive(Wire)]`; its behaviour is `helper/protocol/derive`'s,
standing on the runtime's traits, each type's form written once: `wire::Put` (a value as a field, list element or
union body), `wire::Element` and `wire::Limited` (its one reader, straight into the type; a fail-fast byte bound),
`wire::Fixed` (a struct's fields). The Swift is emitted whole (a Codable encoder measured 10-14x slower). Nothing is
read in place: when a measured hot path needs it, it gets its own reader then, with a benchmark.

Each definition set is also data: `messages::SCHEMA` and `messages::api::SCHEMA` (`src/schema.rs`, written by
helper/protocol/codegen `schema`): each type's shape and fields' forms in order. `Schema::same(form, recorded, actual,
canonical)` is the one comparison of a recorded value with an actual one (the replay check's, helper/captures): the
actual one on the recording's fields only (`within`: a field appended since is not the recording's to compare), then
both as this version decodes and writes them.

`versions/1.json` and the crate root it generates are the old single-file definitions, kept only while landed code
still reads them; they go when the parts' commands replace them.

API `api/1.json` is the complete development baseline (the resolved former v24). It contains `version`,
`doc`, and `part`, `type`, `command`, `notify` lists. The still-used transport `versions/1.json` is separate.
Capture headers identify neither an API version nor a schema hash.

## Extending the API

Future versions are complete JSON files. Previous versions stay frozen; `api::check` validates append-only
changes between consecutive definitions: existing IDs, types and ordered fields stay, new members append.
There is no inheritance, released-file pin inventory, or landed-tree development-history gate.

## Use

```rust
use messages::api::{self, Call, Envelope, EnvelopeCall, Outcome};

// A command, as the app calls it: its part's number and its own, its params.
let command = api::commands::StatsGet::command(params);
let (part, id) = command.id();
let call = Envelope::Call(EnvelopeCall { route: 0, call: 1, part, command: id, params: command.encoded() });
let mut out = Vec::new();
messages::wire::sized(&mut out, |out| call.write(out)); // one element of a link: size-prefixed

// The other end: the command back (None: this version does not know it, answered `Outcome::Unsupported`).
let command = api::Command::read(part, id, &params);
// Types: `X::decode(bytes)` (None when malformed), `x.write(out)` / `x.encoded()`.
```

- Messages and unions derive `Clone, Debug, PartialEq`, and `Eq, Hash, PartialOrd, Ord` where no f64 or `value` is
  inside them (map keys). Enums are open (`FilesKind(pub u16)`, a constant per value, `name()` None for a number this
  version does not name); flags are bools plus `unknown`; unions keep `Unknown(tag, bytes)`. Each is written back
  unchanged.
- `commands::<Part><Command>` is each command's `Call` (numbers, name, `KEY`, params and result, `read_result`,
  `write_result`); `Command`/`Notify` dispatch by `(part, id)`.

## Wire

Both runtimes implement exactly these.

- varint (every length, count, tag, integer field, enum u16, flags): a byte below 128 is the value; otherwise the byte
  is `0x80 | (n - 1) << 4 | top`, then the value's low `8n` bits little endian (n 1 to 8, so at most 9 bytes), `top`
  the value's bits above them (0 when n is 8). Only the shortest form reads: a value the form one byte shorter holds
  is malformed. Signed integers are zigzagged first.
- An integer field's type is its range (u8, u16, u32, u64, i32, i64): a value past it is malformed. f64: 8 bytes
  LE. bool: one byte, 0 or 1. string and bytes: a length (at most the bytes left), then the bytes; a string is valid
  UTF-8. `name` and `path` are bytes of at most 255 and 4096. `T?`: a flag byte 0 or 1, then T. `[T]`: a count (at
  most the bytes left), then the elements.
- A list of structs: the count, the element size once, then the elements packed (count * size at most the bytes
  left; size 0 with elements is malformed). An element read where it is smaller than this version's struct takes
  defaults for the rest; a larger one's extra bytes are skipped: structs grow inside lists too.
- A message where another holds it: its length, then its body: its fields in order, each only while bytes remain (a
  field an older writer did not have takes its default), and bytes after the fields this version knows skipped (a
  newer writer's). A struct the same, its fields fixed-width little endian (u8 1, u16 2, u32 4, u64 8, i32 4, i64 8,
  f64 8, bool 1, an enum of width u8 1, of width u16 2); a field cut short is malformed.
- An enum of width u8 is one byte; of width u16 a varint up to 65535. Flags: a varint bitmask. A union: its tag, a
  length, the variant's body (an unknown tag keeps the bytes).
- `value` (the dynamic tree): a tag, 0 null, 1 false, 2 true, 3 unsigned (varint), 4 negative (zigzag, below zero
  only), 5 f64, 6 string, 7 bytes, 8 list (count, values), 9 map (count, key string and value each); at most 64 levels
  of lists and maps.
- Messages, structs and unions nested more than 32 levels below the top are malformed. At the top (a call's params, a
  result, a notification's data), a type is its body: no length of its own.
- Writers write every field they know, defaults included. A field with `bits` holds only that many low bits.
- `ranges` (a set of positions in a universe a field names or a number gives): a length, then `lead segment (gap
  segment)*` (`ranges.rs` has the encoder every writer shares: the greedy pass over both representable polarities,
  the smaller kept, with the present set winning a tie). Borrowed read validates without building runs; `runs()`
  materializes them.
- A field a later version appends declares its default (unless optional): what a reader takes when an older writer
  did not have it, chosen to behave as before (the spec's rule).

## SHA-256

`sha256::State::new` and `State::plain` hash incremental chunks through `update`; `finish` consumes the state and
returns the full digest. Only the unfinished block, at most 64 bytes, is retained. Clone saves an independent checkpoint, so
temporary bytes can be hashed without losing the last verified prefix if a block needs repair. Streaming, single
inputs and batches share the same compression and final padding.

`sha256::hash` is full SHA-256 with CPU SHA instructions where available; `sha256::plain::hash` is its portable
comparison path. `sha256::batch(inputs, outputs)` hashes independent byte slices in order into equally sized
caller-owned `[u8;32]` outputs, without allocating. Hash changed canonical leaves together, truncate to the tree's
eight-byte hashes, then call `Tree::set` once for that update. The source is shared with the generator
and emitted by the build script, so there is no runtime dependency on the build tool.

On x86 without SHA instructions, AVX2 processes up to eight independent inputs together. It uses the single-input
path when total padded blocks do not exceed twice the group's maximum: measurements put vector cost near two
scalar lanes, so mostly idle lanes would lose. Partial groups use the same vector rounds; SHA-NI and ARM SHA2
remain the single-input paths. Small updates and strongly uneven batches need not accelerate.

Nine interleaved runs on an Intel Xeon E5-2689 v4 (AVX2, no SHA), Rust1.98.1 release, one core. Replay original
output pieces through term, serialize generated row bodies in both visible buffers, hash changed rows and affected
paths to the root. Compare identical tree algorithms using portable rounds or runtime batches; every complete tree
after every update agrees. Parsing/serialization and equality checks are outside timing. Short recordings repeat
to approximately50ms per trial; the table reports medians per original update.

| recording | updates | hashes | plain us/update | batch us/update | plain hashes/s | batch hashes/s | gain |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| seq (flood) |4490|107739|10.817|5.107|2218386|4698255|2.118x|
| apps/vim (redraw) |54|597|16.255|8.000|680113|1381960|2.032x|
| shell (typing) |482|1055|5.062|5.033|432415|434850|1.006x|

The fastest plain trial divided by the slowest batch trial is2.050x/2.001x for flood/Vim. Aggregate canonical-row
hashing is66.00/258.70MiB/s (plain/batch,3.920x). The real libghostty-vt static library, split into1MiB blocks
including its tail (17549452bytes,17inputs), is187.37/833.01MiB/s (4.446x). A single1MiB block is187.68/187.51MiB/s;
one long input with seven short rows is185.77/185.04MiB/s: both select scalar. These numbers describe hashing and
tree maintenance, not terminal parsing or transport. FIPS vectors, every length through1024 and mixed batch counts
agree natively, under QEMU x86 SHA-NI and under QEMU ARM SHA2.

## Tests

`cargo test`: the varint's edges and refusals, scalars' ranges, value trees to their depth (wire.rs); sets of every
shape round trip in no more bytes than as runs, refusals (ranges.rs); the made-up example part (`fixtures/example`)
through the envelope: every command, result and notification written and read back equal, the bytes the Swift tests
constructs independently and round-trips too; SHA-256 vectors.
