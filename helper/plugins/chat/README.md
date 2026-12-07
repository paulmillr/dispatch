# dispatch-protocol-chat

A chat as a tree of states on `helper/protocol/state`, the way a directory listing and its files are, in the protocol's own
shapes: the chat part's definitions (`helper/protocol/messages/api/1.json`, part 6, generated as `messages::api`). Pure: no
I/O, no timers, no threads. Depends on `helper/protocol/state`, `helper/protocol/messages` and `helper/protocol/zstd` (the history's blocks).

## States

Each is what the app opens with `chat.open` under an object id; the driver (helper/bin `parts/chat.rs`) maps the
`ChatKey` to a chat and a `Child`, and sends its value whole in chat's own notification each time it changes (`value`:
the listing, the open records or a block's decompressed, a text).

- `Child::Top` (key `chat`): a `ChatListing`, the sealed blocks' roots, the open records' root and the chat's
  `ChatValue` (model, effort, fast; busy, activity and the rest of its status; the harness's name, for display only;
  the queue; the open interactions). It changes whenever anything does, and stays small.
- `Child::Block(i)` (key `block`): a `ChatBlock`, up to 16 KiB of `ChatRecords` compressed with zstd. A record never
  crosses blocks; one longer than a block has a block of its own. A block never changes again, so its chunks travel
  once, and the app opens only the blocks it shows.
- `Child::Open` (key `open`): a `ChatRecords`, the frozen records not yet in a block, then the records still changing,
  replaced whole on every change. Only the newest is ever sent.
- `Child::Output(record)` and `Child::Diff(record, document)` (keys `output`, `diff`): a record's tool output, a
  document's diff, as text. The record names each by length and root (`ChatFile`), so the app shows the one its record
  names; they are opened when shown. A frozen record's stay; an open record's go with it.

## API

- Sender: `Chat::set(frozen, open, value) -> changed`, each an `Item` (a `ChatRecord` with its output, its documents'
  diffs and its subagent's items; the record's references to them are set from these). `frozen` is the items that froze since the
  last call, in order (they follow the history and never change again); `open` is the items after them; `value` the
  chat's value. The caller decides when a record is final: the bridge knows each harness. `changed` lists each state
  with a new version (its root to push) and the chunk positions that changed (to push before anyone asks).
  `state(&child)` gives a state; `value(child, state)` its value as the app takes it whole.
- Receiver: the connection's `state::Table` with `Child` keys. `children(child, state)`: a held listing names its
  blocks and open records, each at the root it names (the table opens them, asks about the listing again while one
  is not at it, closes what a new listing no longer names). `read(state)` gives the records in order and the value
  only once the listing and every state it names are complete with those roots, so it is always a chat the sender
  had. `command(chat, change)` is the chat.open (the child's `ChatKey`) / chat.close for a table change. Outputs and
  diffs are states the app opens apart, at the root their record names (`Table::open`'s pin).

## Limits

- The caller says which records froze. Harnesses change more than the last record (one finishes an earlier item after
  the next began; one finishes a background command after its turn ended), so the open part may hold several.
- The chat's catalog (key `catalog`, a `ChatCatalog`) and the host's chat list (key `list`, a `ChatList`) are values
  the driver makes from the instance's answers; this crate holds neither.
- The app and a parent helper over ssh take values whole (no MTU on those links). Over UDP a value may not fit a
  datagram: there it goes as this crate's states in chunks (`state(&child)`, the receiver's `state::Table` with
  `children`, `read`, `command`), with chat's own root/chunk/hashes/gone notifications and have/get_hashes/cancel
  commands (helper/protocol/state README, "A part's definitions"): not declared or wired yet.
- `read` decodes the whole chat (all blocks) each time; showing the last records before the history arrives needs
  only the listing and the open records.
- `read` trusts the sender's block length as helper/protocol/state trusts its counts: it reserves that much to decompress.
- One `State::set` of the open records copies the unsealed history and the open records each change: at most a block
  and the open records.

## Tests

`cargo test`, on every chat.open call in `fixtures/chat.bin` (PROVENANCE.md: recorded claude, codex and pi chats and
two long histories, through the helper's own merge), each step's frozen split the one a bridge knowing the future
would make. The test's app opens every output and diff the chat it holds names, over the same link:

- `converges`: steps taken a few at a time over clean and lossy links (loss, doubles, delays, flipped bits), the sender
  pushing changes or announcing only the listing's root and answering (the app then pulls every other state): every
  chat the app shows, outputs and diffs included, is one the sender had, never older than the last shown, and it ends
  at the sender's last chat.
- `travels`: over a clean link with every change pushed, the app holds exactly the sender's chat after each step
  without asking for anything, every sealed block's chunks travel exactly once, and everything pushed coming again
  afterwards in any order leaves the app at the last chat.

## Numbers

On the fixtures (`travels`): 1,058 chunks pushed over all steps, where sending every state whole at each step would be
2,462; the 5 sealed blocks hold 82,763 bytes of records in 29,486 (zstd level 1, 2.8x). A tool's output is no longer
repeated in its record's presentation, so records are small.
