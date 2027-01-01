# dispatch-protocol-codegen

The protocol's generator: definitions in JSON read into one model, checked, and rendered as Rust, as Swift and as data
(`schema`). One front end, two backends: a definition cannot be read two ways, and both outputs read and write the same
bytes (the Swift package's `ApiTests` read the Rust side's). No dependencies. Build scripts call it.

There are two sets of definitions:

- **The parts' definitions** (`helper/protocol/messages/api/<N>.json`): every command and notification. This is what you
  edit.
- **The older frame definitions** (`helper/protocol/messages/versions/1.json`): frames and the types they reach, still
  used inside the helper and by captures. The app gets none of them.

The frames of `helper/udp` are written by hand (`udp/src/frame.rs`), so nothing checks a change to them against
older helpers.

## Use

```rust
let parts = codegen::api::versions(dir)?.pop().unwrap();    // every version, each checked against the one before
let rust = codegen::api::rust(&parts);                      // helper/protocol/messages includes it (module `api`)
let table = codegen::schema::api(&parts, "SCHEMA");         // the same definitions as data
let swift = codegen::api::swift_files(&parts, "Api");       // DispatchWire's Api.swift and Api+<Part>.swift
codegen::write(&path, &text)?;                              // only when it changed (a temporary file renamed over it)
let frames = codegen::model::versions(dir)?;                // versions/<N>.json, then rust::generate, schema::types
```

## The definitions

Rules of the type language, shared by both sets (`model::rules`, every refusal tested).

- `types`, each `name`, `doc` and a `kind`:
  - `message`: `fields` (`name`, `type`, `doc`): varint integers, grows at the end;
  - `struct`: the same, fixed-width fields only (integers, f64, bool, enums), little endian, at least one;
  - `enum`: `width` u8 or u16, `values` (`id`, `name`): open (an unknown number is kept);
  - `flags`: `bits` (`bit` 0 to 63, `name`): unknown bits kept;
  - `union`: `variants` (`id`, `name`, and `type`, inline `fields` (the message `<union>_<variant>`), or nothing;
    `limit`: how long, in ms, an item of the kind lives; not part of the wire).
- Field types: `u8`, `u16`, `u32`, `u64`, `i32`, `i64`, `f64`, `bool`, `string`, `bytes`, `value` (the dynamic tree),
  `ranges` (a set of positions: a message's field only, with `universe`, a number or an earlier unsigned field), a
  type's name, `T?`, `[T]` (`[u8]` is refused: write `bytes`).
- Field attributes: `bits` (an unsigned integer's low bits only), `universe`, `default` and `because` (a declared
  default: a number, a bool, a string or an enum value's name, `[]`/`{}`; required for every field a later version
  appends, unless optional), `omitted` (a list at a message's end, not written while it and the fields after it are
  empty: the value then keeps the bytes, and the hash, it had before the list was added).
- `secret` and `clock` mark a field for captures and never change the wire. A `secret` value is masked in recordings. A
  `clock` is a time, so on an integer only. A later version may add a mark, and may unmask a value that turned out to be
  public, but never removes or moves a clock.
- Names are lowercase words joined by single underscores, none before a digit, so a name and its camel form turn into
  each other. They are unique as the backends write them, and some are reserved. Ids are unique. No type holds itself
  other than through a list. Keywords of either language are escaped.
- **Append-only** between consecutive versions (`model::check`): everything stays with its numbers, names, kinds and
  marks. Messages and structs only gain fields at the end; enums, flags and unions only gain values (a variant's `limit`
  may change). Old peers skip what they do not know and default what they lack, so any two versions talk, and recordings
  of old versions read under new code.

Only in `versions/<N>.json`:

- `classes`: frame type ranges covering 1 to 255, each with its header type or none, and for log and stream classes the
  header field (`count`) that says how many positions or bytes a frame holds. `queues`: ranges covering 1 to 255, each
  inside one class. Both are fixed in version 1.
- `frames`: `id` (in its class's range), `name`, `class`, `doc`, and `fields` or `body`. `[frame]` is a counted sequence
  of frames that keeps its original bytes, unknown tails included.
- `values`, `methods`, `codecs`: rendered for tests only.
- Every string and bytes leaf must declare a byte bound with a reason
  (`"bounds":{"type":{"max":4096,"because":"raw pathname budget"}}`), checked by `model::bounded`. The parts'
  definitions may declare one. A bound cannot change once released; its reason may be clarified.
- `Definitions::staging` derives the largest upload body and envelope from those bounds and refuses one that has none.

## The parts' definitions (`api`)

`api::versions` reads `<N>.json`, one complete file per version: no inheritance, and the build uses the newest. A file
contains `version`, `doc`, and these lists (an omitted one is empty):

- `part`: `{"id", "name", "doc"}`: the part's number in `Command` and `Notify`, one word, its id unique.
- `type`: one type per entry, as above. A part prefixes its types with its name (`git_status`).
- `command`: `{"id", "name", "doc", "params": a message, "result"}` (no result: nothing).
- `notify`: `{"id", "name", "doc", "type"}`.

A command's or notification's id is its part's own (the wire carries `part, id`) and is never renumbered. Two with one
id, or two names that give one output name (`queue.add`, `queue_add`), fail naming both. Unknown top-level keys and
duplicate names are refused.

Marks on a command or notification. Each lists fields of its message, in their order, and none changes the wire. A later
version may add one, never take it away:

- `key` (a command): last one wins. A newer undelivered command with the same values in these fields replaces an older
  one; `[]` is one key for the whole command. `report` marks a keyed command that only says what the app's UI shows, so
  a replay never waits for it.
- `state` (a notification): a whole state of the object these fields name. A link keeps only the newest waiting.
- `once` (a notification): a one-time event of whoever these fields name. A link keeps the newest and drops it past its
  variant's `limit`.
- `calls`, `calls_zero`, `tickets`: fields that hold a call number or a journal ticket, which a replay renumbers.

Two rules for types:

- `object` is a link-local object reference, encoded as `u32`. Use it wherever a value refers to a link object, nested
  ones too: the helper's relay rewrites them by walking the generated `objects` / `objects_mut`. A plain `u32` named
  `object`, `pty` or `pane` is refused.
- `name` (at most 255 bytes) and `path` (4096) are byte strings that fail fast.

`api::rust` writes declarations only (`#[derive(Wire)]` with `#[wire(...)]` attributes); the behaviour is
`helper/protocol/derive`'s. `api::swift_files` writes whole Swift code. Both give the types, `Command` and `Notify` (one
variant per part; `read` answers None for one this version does not know), and a descriptor per command
(`commands::<Part><Command>` / `<Ns>.Commands.<Part><Command>`: its numbers, name, key, params and result type).

The `envelope` type carries them: `call` (route, call, part, command, params), `cancel`, `result` (`outcome`: ok with
the result, error, unsupported), `notify` (route, part, notify, data). `route` names the host (0: the helper at the
other end), `call` numbers a route's calls.

## Other outputs

- `schema`: a definition set as data (`messages::schema::Schema`): each type's shape and its fields' forms in order,
  with their marks. The replay check compares by it and the capture recorder walks it.
- `rust`: the older definitions' types, frames and tables, over `helper/protocol/messages/src/wire.rs`. Records
  reachable from channel headers also expose `Type::rewrite`, which replaces named fields and copies every other byte as
  it was, unknown suffixes included.
- `surface`: `Command` and `Notify` over the older methods, for tests.
