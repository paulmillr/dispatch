# dispatch-protocol-messages

Dispatch's protocol messages: the wire format, and the types generated from the definitions.

- `api/<N>.json`: the parts' definitions, every command and notification, one complete file per version
  (helper/protocol/codegen README "The parts' definitions"). `helper/protocol/codegen` renders the newest: as the Rust
  `api` module (build.rs), and as the Swift package's `Api.swift` and `Api+<Part>.swift` (`helper/protocol/swift`),
  which the build rewrites because Xcode never runs cargo. Commit them with the definitions.
- `versions/1.json`: the older frame definitions, which the crate root is generated from. The helper and the captures
  still use some of its types.
- `src/wire.rs`, `src/ranges.rs`: the runtime the generated code stands on. The behaviour of the generated Rust types is
  `helper/protocol/derive`'s, each type's form written once. Every type has one reader, straight into its owned form.
- `SCHEMA` and `api::SCHEMA`: each set of definitions as data. `Schema::same` is the one comparison of a recorded value
  with an actual one: on the recording's fields only, since a field appended later is not the recording's to compare.

Capture headers hold neither an API version nor a schema hash, so a new version invalidates no recording.

## Extending the API

A version is frozen once an app release ships it (the release's tag has the file). A change is then a new complete
`api/<N+1>.json`: copy the newest file and add to it. While no release has the newest file, change that file instead of
adding another.

Only add, in both cases: ids, names, types and the order of fields stay, and new fields go at the end, optional or with
a default. A list added to a value inside a state (a chat's, which is compared by its hash) is also `omitted`: otherwise
every recording of such a state has another root. Between two files `api::check` refuses anything else. Inside an
unreleased file nothing checks it, but development builds and the helpers they left on hosts already talk by it.

The number is for the definitions only. It is never sent: peers skip what they do not know and default what they lack.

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
  is `0x80 | (n - 1) << 4 | top`, then the value's low `8n` bits little endian (n 1 to 8, so at most 9 bytes), `top` the
  value's bits above them (0 when n is 8). Only the shortest form reads: a value the form one byte shorter holds is
  malformed. Signed integers are zigzagged first.
- An integer field's type is its range (u8, u16, u32, u64, i32, i64): a value past it is malformed. f64: 8 bytes LE.
  bool: one byte, 0 or 1. string and bytes: a length (at most the bytes left), then the bytes; a string is valid UTF-8.
  `name` and `path` are bytes of at most 255 and 4096. `T?`: a flag byte 0 or 1, then T. `[T]`: a count (at most the
  bytes left), then the elements.
- A list of structs: the count, the element size once, then the elements packed (count * size at most the bytes left;
  size 0 with elements is malformed). An element read where it is smaller than this version's struct takes defaults for
  the rest; a larger one's extra bytes are skipped: structs grow inside lists too.
- A message where another holds it: its length, then its body: its fields in order, each only while bytes remain (a
  field an older writer did not have takes its default), and bytes after the fields this version knows skipped (a newer
  writer's). A struct the same, its fields fixed-width little endian (u8 1, u16 2, u32 4, u64 8, i32 4, i64 8, f64 8,
  bool 1, an enum of width u8 1, of width u16 2); a field cut short is malformed.
- An enum of width u8 is one byte; of width u16 a varint up to 65535. Flags: a varint bitmask. A union: its tag, a
  length, the variant's body (an unknown tag keeps the bytes).
- `value` (the dynamic tree): a tag, 0 null, 1 false, 2 true, 3 unsigned (varint), 4 negative (zigzag, below zero only),
  5 f64, 6 string, 7 bytes, 8 list (count, values), 9 map (count, key string and value each); at most 64 levels of lists
  and maps.
- Messages, structs and unions nested more than 32 levels below the top are malformed. At the top (a call's params, a
  result, a notification's data), a type is its body: no length of its own.
- Writers write every field they know, defaults included, except an `omitted` list (codegen README) at a message's end
  while it is empty. A field with `bits` holds only that many low bits.
- `ranges` (a set of positions in a universe a field names or a number gives): a length, then
  `lead segment (gap segment)*` (`ranges.rs` has the encoder every writer shares: the greedy pass over both
  representable polarities, the smaller kept, with the present set winning a tie). Borrowed read validates without
  building runs; `runs()` materializes them.
- A field a later version appends declares its default (unless optional): what a reader takes when an older writer did
  not have it, chosen to behave as before (the spec's rule).

## SHA-256

`sha256::hash` uses the CPU's SHA instructions where there are any, `sha256::plain::hash` is the portable path it is
checked against, and `sha256::State` hashes in chunks (clone it for a checkpoint). The source is shared with the
generator, so there is no runtime dependency on the build tool.

`sha256::batch(inputs, outputs)` hashes independent slices without allocating. On x86 without SHA instructions AVX2
takes up to eight at once, but only when their blocks together are more than twice the longest input's: with mostly idle
lanes (one long input, a few short ones) one by one is faster. Hash all changed leaves in one batch, then call
`Tree::set` once: on a flood of terminal rows that halved the time an update took, on single keystrokes it changed
nothing.
