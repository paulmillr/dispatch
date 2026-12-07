# dispatch-protocol-codegen

The protocol's message generator: the per-version definitions (`helper/protocol/messages/versions/<N>.json`) read into one
model, checked, and rendered as Rust and as Swift (and as data: `schema`). One front end, two backends: a definition
cannot be read two ways, and the bytes each output reads and writes are the same (the Swift package's `ApiTests` read
the Rust side's bytes). Every type has one reader, straight into its owned form; nothing is read in place. No
dependencies; build scripts call it (`helper/protocol/messages/build.rs`).

`prototype` is the generator of sync's earlier definitions (`protocol/sync/messages`), kept as it was until sync moves
onto `helper/protocol/messages`.

## Use

```rust
let versions = codegen::model::versions(dir)?;          // every version, each checked against the one before
let newest = versions.last().unwrap();
let rust = codegen::rust::generate(newest);             // helper/protocol/messages includes it
let table = codegen::schema::types(newest, "SCHEMA");   // the same definitions as data (messages::schema)
let parts = codegen::api::versions(dir)?.pop().unwrap();
let swift = codegen::api::swift(&parts, "Api");         // helper/protocol/swift/Sources/DispatchWire/Api.swift
codegen::write(&path, &swift)?;                         // only when it changed (a temporary file renamed over it)
```

## The definitions

The shipped draft declares a byte budget for every string/bytes leaf. A declaration keeps its original type string and
adds `"bounds":{"type":{"max":4096,"because":"raw pathname budget"}}`; scalar method results and slots use the
same map with `result`/`slot` keys. It composes through optional/list types and covers scalar union alternatives,
values and method outputs too. Maxima are nonnegative integers, reasons nonblank, defaults must fit, and a released
numeric bound cannot change. Reasons may be clarified. The messages build calls `model::bounded` to require completeness;
older prototype and generated compatibility fixtures retain their original contracts.

`Definitions::staging` derives `(raw body limit, largest envelope)` from the bounded upload shapes using checked
wire-size arithmetic. An unbounded/recursive upload envelope is refused. Both backends expose their sum as one staging
quota for all methods, including parameters not marked as bodies. Aggregate admission belongs to the storage owner;
individual field maxima do not bound repeated counts or unknown future suffixes.

`model::versions` reads consecutive complete definitions and checks append-only changes between them.
The development release-pin inventory and landed-tree history gates have been removed.

- `{"version": N, "doc", "classes", "frames", "types", "values", "methods", "codecs"}`.
- `classes`: frame type ranges covering 1 to 255 exactly (fixed in version 1), each with its header type (a message) or
  none, and for log and stream classes the header field (`count`) that says how many positions or bytes a frame holds
  (its body's first field: a list, or bytes). `queues`: ranges covering 1 to 255 exactly, each inside one class, with
  their queue (0 none, 1 to 5 integration.md 1.10), fixed in version 1.
- `frames`: `id` (in its class's range), `name`, `class`, `doc`, and `fields` (the body's) or `body` (a message type).
- `types`, each `name`, `doc` and a `kind`:
  - `message`: `fields` (`name`, `type`, `doc`, `id: true` for a node id): varint integers, grows at the end;
  - `struct`: the same, fixed-width fields only (integers, f64, bool, enums), little endian, at least one;
  - `enum`: `width` u8 or u16, `values` (`id`, `name`): open (an unknown number is kept);
  - `flags`: `bits` (`bit` 0 to 63, `name`): unknown bits kept;
  - `union`: `variants` (`id`, `name`, and `type`, inline `fields` (the message `<union>_<variant>`), or nothing;
    `limit`: how long, in ms, an item of a log's kind lives; not part of the wire).
- Field types: `u8`, `u16`, `u32`, `u64`, `i32`, `i64`, `f64`, `bool`, `string`, `bytes`, `value` (the dynamic tree),
  `ranges` (a set of positions: a message's field only, with `universe`, a number or an earlier unsigned field), a
  type's name, `T?`, `[T]` (`[u8]` is refused: write `bytes`). Field attributes: `bits` (an unsigned integer's low
  bits only), `universe`, `default` and `because` (a declared default: a number, a bool, a string or an enum value's
  name, `[]`/`{}`; required for every field a later version appends, unless optional).
- `[frame]` is a counted sequence of native frames, using the same class/header/body codec as packet bodies. It
  composes with optional/list wrappers; bare `frame` is not a field kind. Its owned `Frames` retains original bytes,
  including unknown tails, and its reader is a lazy list of typed frame readers.
- `values`: `id`, `name`, `type`, `object` (what they are about), `frame` (the value-class frame that carries it). `methods`: `id`, `name` (dotted words), `params` (a
  message), `result`, `outputs` (`id`, `name`, `type`), `slot`, `class` (its replies' priority), `subject` (the param
  naming its pane), marks `writes`, `subscription`, `poll`, `body`, `state` (replaceable query results, keyed by the
  method and all params within a viewer/route incarnation). Absent marks are false. `codecs`: `id`, `name`.
- A method's optional `key: [param names]` declares replacement of undelivered commands. Names are unique and in
  parameter order; absent means no replacement, an empty list one key for the whole method. `state` queries implicitly
  key all params; an explicit key on one must list them all. The key declaration is fixed across released versions.
- Each file's own rules (`model::rules`, every refusal tested): names are lowercase words joined by single
  underscores, none before a digit (so a name and its camel form turn into each other); names unique as the backends
  write them (no type or frame named `frame`, `frames`, `header`, `value_data`, `payload`, `read`, `methods`, `self`, `type`,
  `protocol`; enum values and methods unique by their camel form, a method's outputs `<Method>Output`); ids unique;
  every type named exists; no type holds itself other than through a list (it would have no finite value); a
  subject names a param, and a method that writes to a terminal has one. Keywords of either language are escaped by
  the backends (`r#type`, `` `default` ``).
- The append-only rule between consecutive versions (`model::check`): classes identical; every frame, type, value,
  method and codec stays with its numbers, names, kinds and marks; messages and structs only gain fields at the end;
  enums, flags and unions only gain values (a variant's `limit` may change); methods only gain outputs; every field a
  version appends declares its default (or is optional). Old peers skip what they do not know and
  default what they lack, so any two versions talk, and recordings of old versions read under new code.

## The parts' definitions (`api`)

`api::versions` reads `helper/protocol/messages/api/<N>.json`, one JSON file per API version,
apart from the legacy transport definitions (`messages/versions/1.json`). A version file contains
`version`, `doc`, and these lists:

- `part`: `{"id", "name", "doc"}`: the part's number in `Command` and `Notify`, one word, its id unique.
- `type`: one type per entry, as above (`types`). A part prefixes its types with its name (`git_status`).
- `command`: `{"id", "name", "doc", "params": a message, "result"}` (no result: nothing), and
  `key`: the params fields (in their order) that make it "last one wins", a newer undelivered one with the same values
  replacing an older; `[]`: one key for the whole command.
- `notify`: `{"id", "name", "doc", "type"}`.

Omitted lists are empty. Each object's name occurs once per list. Each future version is complete;
there is no inheritance. Per-object directories remain supported for small generator tests.

`object` is a link-local object-reference type, encoded exactly as `u32`. Use it through optional, list and nested
shapes wherever a value refers to a link object; host identities such as mux node ids keep their own types.
Plain `u32` fields named `object`, `pty` or `pane` (including plural and underscore forms) are refused. Generated
Rust `objects` / `objects_mut` walk those references in schema order and retain unknown fields when rewriting (the
helper's relays; the app never forwards, so Swift has none). Command dispatch also exposes the result's references by its command id.

Unknown top-level keys and duplicate object names are refused. A command's or notification's id is
its part's own (the wire carries `part, id`): two with one id fail naming both, as do two parts with one id and two
names one output name (`queue.add`, `queue_add`). Ids are never renumbered. Types are read in name order, parts and
their commands and notifications in id order, whatever the lists' order. Between versions the append-only rule holds
(`model::check` for the types; parts, commands and notifications keep their numbers, names, types and keys).
The sole production API baseline is now v1, with the former v24 shape. Byte
strings that fail fast: `name` (255 bytes) and `path` (4096) are written as types (`path`, `[name]?`) and read as
`bytes` with that bound. No classes, frames, queues, values or codecs: those are other layers'.

`api::rust` / `api::swift` render a version: its types (Rust: declarations only, `#[derive(Wire)]`, with `#[wire(...)]` attributes for what a declaration does not say: ids, universes,
bounds, bits, defaults; the behaviour is `helper/protocol/derive`'s. Swift: the backend above, whole), `Command` and `Notify` (one
variant per part, each the part's own; `id()` its numbers, `write`, `read(part, id, bytes)`: None for one this version
does not know), and a descriptor per command (`commands::<Part><Command>` / `<Ns>.Commands.<Part><Command>`: `Call`
with its numbers, name, key, params and result type, `command(params)`, `read_result`, `write_result`). The
`envelope` type carries them: `call` (route, call, part, command, params), `cancel`, `result` (`outcome`: ok with the
result, error, unsupported), `notify` (route, part, notify, data). `route` names the host (0: the helper at the other
end), `call` numbers a route's calls.

## Outputs

- `rust`: the types (each its writer and its reader), frames, tables and method descriptors (helper/protocol/messages
  README), over `helper/protocol/messages/src/wire.rs`.
  Fixed records with only integer, boolean or enum/flags fields also derive `Eq`; float records keep `PartialEq`.
- `surface`: the app's `Command` (one variant per part, the first word of a method's name, each the part's methods
  with their params) and `Notify` (the same for the methods' outputs, as each method's own output enum); a command's
  result type is its method's.
- `swift` (through `api::swift`): the parts' types inside the namespace it is given, over
  `helper/protocol/swift/Sources/DispatchWire/Wire.swift`; see `helper/protocol/swift/README.md`.
- `schema`: a definition set as data (`messages::schema::Schema`: each type's shape, fields' forms in order with their
  `secret`/`clock` marks, the parts' payload forms): the replay check's comparison and the capture recorder walk it.
- Records reachable from channel headers also expose `Type::rewrite`. The generated field
  walk offers each field's schema name and original encoded span (absent for a missing writer tail). No replacement
  copies that span exactly; a replacement supplies the complete declared field encoding. Unknown suffixes and
  untouched nested metadata stay byte-for-byte intact. Inserting past an unsupplied missing prefix is refused.
  This shares the ordinary field readers and follows the declared type graph, including recursive lists; frame
  bodies and unrelated types do not gain another codec.

## Tests

`cargo test`: `api`: the made-up example part (`helper/protocol/messages/fixtures/example`, two parts) read whole, every
refusal by its message, the append-only rule over a second version; each file's rules and the append-only rule (every refusal by its message), the real definitions load;
release pin lifecycle/whole definitions and SHA-256 vectors across block/padding boundaries. The reference recipe is
Python's `hashlib.sha256(bytes(i % 251 for i in range(n))).hexdigest()`; the test lists its input lengths.
