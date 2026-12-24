# dispatch-protocol-chat

A chat as a tree of states on `helper/protocol/state`, the way a directory listing and its files are, in the
protocol's own shapes (`messages::api`, the `chat*` entries of `helper/protocol/messages/api/<N>.json`). Pure: no I/O,
no timers, no threads. The driver is `helper/bin` `parts/chat.rs`.

## States

Each is what the app opens with `chat.open` under an object id. The driver maps the `ChatKey` to a chat and a `Child`.
It sends the value whole to the app and over ssh (`value`: the listing, records, a text), and in pieces over UDP
(`parts/chat/udp.rs`).

- `Child::Top` (key `chat`): a `ChatListing`, the sealed blocks' roots, the open records' root and the chat's
  `ChatValue` (settings, activity, queue, open interactions). It changes whenever anything does, and stays small.
- `Child::Block(i)` (key `block`): a `ChatBlock`, up to 16 KiB of `ChatRecords` compressed with zstd. A record never
  crosses blocks; one longer than a block has a block of its own. A block never changes again, so its chunks travel
  once, and the app opens only the blocks it shows.
- `Child::Open` (key `open`): the frozen records not yet in a block, then the records still changing, replaced whole
  on every change.
- `Child::Output(record)` and `Child::Diff(record, document)` (keys `output`, `diff`): a record's tool output, a
  document's diff, as text. The record names each by length and root (`ChatFile`), so the app shows the one its record
  names. They are opened when shown. A frozen record's stay; an open record's go with it.

The chat's catalog (key `catalog`) and the host's chat list (key `list`) are values the driver makes itself.

## API

- Sender: `Chat::set(frozen, open, value) -> changed`. `frozen` is the items that froze since the last call, in order
  (they never change again); `open` is the items after them. The caller decides when a record is final, since it knows
  each harness: some finish an earlier item after the next began, so the open part may hold several. `changed` lists
  each state with a new version and the chunk positions that changed.
- Receiver: the connection's `state::Table` with `Child` keys, `children` and `command`. `read(state)` gives the
  records and the value only once the listing and every state it names are complete with those roots, so it is always
  a chat the sender had. It decodes every block each time.

## Limits

- A block that says it expands to more than 16 MiB is refused.
- One `Chat::set` copies the unsealed history and the open records each change: at most a block and the open records.

## Tests

`cargo test`, on histories built from typed records (growing output, edited open records, sealed blocks): `converges`
checks that every chat the app shows over lossy links is one the sender had and that it ends at the last; `travels`
checks that over a clean link every sealed block's chunks travel exactly once.
