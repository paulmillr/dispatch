# ssp: mosh's protocol, both roles, without I/O

A Rust implementation of the wire protocol of [mosh](https://mosh.org) (its state synchronization protocol), for the
client role (talking to a stock `mosh-server`) and the server role (serving a stock `mosh-client`). It is the protocol
only: no sockets, no clock, no processes, no terminal emulator. It was written from the specification in `spec.md`
and the RFCs it cites, without mosh's source, and is tested byte for byte against captures of stock mosh 1.4.0.

- Input: received datagrams (with their source address and ECN mark), local changes (keys and resizes, or screen
  changes), and the current time in milliseconds of a monotonic clock.
- Output: datagrams to send, the next deadline, the peer's newest state, and connection facts (last heard, last
  contact, last round trip, RTT and RTO, datagram counts for loss, shutdown status, when to change source port).
- Zero dependencies, stable Rust, edition 2024. AES runs on the CPU's AES instructions only (see Crypto).

## Layers

The lower layers know nothing about mosh's messages or terminals, and none of them is tied to one cipher or one
compressor: every limit and timer of stock mosh is a parameter that mosh mode (`mosh.rs`) sets, and encryption and
compression are interfaces mosh mode fills with AES-128-OCB and zlib. Dispatch's own protocol can run the same outer
layers with its own settings, messages, AEAD (an XChaCha20-Poly1305 would fit) and compressor (zstd, or none).

| layer     | files                                       | spec       | does                                                                     |
| --------- | ------------------------------------------- | ---------- | ------------------------------------------------------------------------ |
| crypto    | `aes.rs`, `ocb.rs`                          | 3.2        | AES-128 (`Cipher` trait, hardware only), OCB per RFC 7253                |
| codecs    | `codec.rs`, `zlib.rs`, `zlib/*`, `proto.rs` | 4, 5       | `Codec` trait; zlib inflate (output limit) and deflate; protobuf         |
| datagrams | `datagram.rs`                               | 3          | `Aead` trait; header, sequence numbers, timestamps and their echo, RTT   |
| fragments | `fragment.rs`                               | 4          | split messages into datagrams, reassemble several messages at once       |
| transport | `transport.rs`                              | 3, 4       | messages (opaque bytes) to datagrams and back; follows a roaming client  |
| sync      | `sync.rs`                                   | 6          | state numbers, acks, sent and held states, timers, shutdown (`State`)    |
| mosh mode | `mosh.rs`, `mosh/*`                         | 2, 5, 7, 9 | constants, sync message, diff items, input and terminal states, sessions |

### Interfaces

```rust
// datagram.rs: each datagram sealed under a nonce derived from its 64-bit header (direction bit, sequence number).
pub trait Aead {
    fn tag(&self) -> usize;
    fn seal(&self, nonce: u64, data: &mut [u8], tag: &mut [u8]);
    fn open(&self, nonce: u64, data: &mut [u8], tag: &[u8]) -> bool;
}
// codec.rs: a mode compresses each message (or not) above the transport.
pub trait Codec {
    fn compress(&self, data: &[u8], out: &mut Vec<u8>);
    fn decompress(&self, data: &[u8], limit: usize, out: &mut Vec<u8>) -> Result<(), codec::Error>;
}
// sync.rs: what the engine synchronizes.
pub trait State: Clone + PartialEq {
    fn diff(&self, base: &Self, out: &mut Vec<u8>);
    fn apply(&mut self, diff: &[u8]) -> Result<(), sync::Invalid>;
    fn floor(&self) {}
}
// mosh/terminal.rs: the caller's screen model.
pub trait Screen: Clone + PartialEq {
    fn size(&self) -> (u16, u16);
    fn resize(&mut self, cols: u16, rows: u16);
    fn feed(&mut self, host: &[u8]);
    fn draw(&self, base: Option<&Self>, out: &mut Vec<u8>);
}
```

`Ocb<C: Cipher>` implements `Aead` (nonce: 4 zero bytes and the header) and `zlib::Zlib` implements `Codec`;
`Transport<A, E: Aead>` takes any AEAD (a test runs it with a stand-in of other nonce and tag sizes).

### What mosh mode adds

- `connect.rs`: the session key's text form and the `MOSH CONNECT <port> <key>` line (parse and produce).
- `message.rs`: the sync message (protobuf, protocol version 2, random padding); `session.rs` compresses it with zlib.
- `item.rs`: diff items (bytes, resize, echo acknowledgment), shared by both state types.
- `input.rs`: the client's state, the append-only list of input events; the server's key translator (`ESC O A` to
  `ESC [ A` unless the application set cursor key mode).
- `terminal.rs`: the server's state as a screen and an echo acknowledgment. The screen model is the caller's: a type
  implementing `Screen` (`size`, `resize` and `feed` for the client role, `draw` for the server role).
- `session.rs`: `Client` and `Server`. The server detaches as stock does: once a send finds the client silent for
  40 s it sends nothing at all (no datagram, sequence number or state) until the client is heard again, then answers
  at once; shutdown while detached ends it without the exchange.

## Using it

```rust
// Client: `screen` is a blank screen of the size the server starts with; (cols, rows) is the real size.
let mut client = Client::new(&key, screen, (cols, rows), now, seed)?;
client.keys(now, b"ls\r");
let mut out = Vec::new();
let hop = client.send(now, &mut out)?;        // send `out` to the server; on `hop`, use a new source port next
client.receive(now, congested, &datagram)?;   // true when the server's screen changed: client.screen(), client.echo()
let wake = client.deadline(now);              // call `send` again at this time (or on any input)

// Server: learns the client's address from its datagrams.
let mut server = Server::new(&key, screen, now, seed)?;
let mut input = Vec::new();
server.receive(now, from, congested, &datagram, &mut input)?; // Item::Bytes (keys) and Item::Resize, in order
server.screen(now) /* change the screen model */;
server.send(now, &mut out)?;                  // send `out` to server.peer()
```

`seed` feeds the padding's randomness (padding is inside the ciphertext: only its length shows). Datagram sizes:
`Session::budget` with `mosh::BUDGET` once the address family is known (500 bytes before).

`server.screen(now)` opens the screen for change; when the edit ends, a change from the last sent state starts the
8 ms collection delay, and an edit that changes nothing does not (so the screen can be written on every pty read).

Ending a session, as a stock server and client do:

- `shutdown(now)`: the application ended (server) or the user quit (client). The local state is frozen and the
  shutdown exchange runs: the peer's acknowledgment ends it cleanly. After 16 shutdown messages the session decides at
  its next wake-up (the next datagram to arrive, or the time the next message would be due): clean only if that
  datagram is the acknowledgment, else it gives up (`Closed { clean: false }`; stock clients then warn that the
  server may still be running); 10 s at most. A server with nobody to tell (no client heard yet, or detached) keeps
  the exchange pending, sending nothing, and runs it at once if a client is heard within the 10 s.
- `stop(now)`: a stop request (a signal). Like `shutdown`, but a server ends at once, without the exchange, when
  there is nobody to tell (no client heard yet, or detached) or when an exchange already runs (a second request); a
  client ignores further requests while its shutdown runs.
- Keep calling `send` at `deadline` (it includes the give-up time) until `status(now)` is `Closed`, then exit.

## Server roaming

`roam::Roam<A>` is the shared policy for a server whose address changes. It performs no I/O: give it monotonic
milliseconds, resolver results and fresh authenticated datagram outcomes. `A` can be any address type with `Clone + Eq`.

```rust,ignore
let config = roam::Config { silence: 10_000, retry: (1000, 60_000), probes: 4 };
let mut route = roam::Roam::new(config, Some(bootstrap_name), address, now);
if let Some((id, name)) = route.resolve(now) {
    // Resolve name in the background. On completion, including failure (an empty answer):
    route.resolved(later, id, addresses);
}
// Copy each already sealed datagram unchanged to every route.destinations().
// After Link::open, pass true only when Opened::fresh is true:
route.receive(now, &source, fresh);
```

- Pass the bootstrap's resolved SSH `HostName`, or `None` for a literal address; literal endpoints never request DNS.
- While replies arrive, no lookup occurs. After silence, completed lookups back off exponentially between the supplied
  bounds; a query remains pending until its caller reports its outcome. DNS errors use an empty answer.
- DNS adds up to `probes` distinct extra destinations; the current destination stays in use. Prefer the latest answer,
  then retain earlier probes in their previous order while capacity allows. Empty or current-only answers keep the
  probes, so delayed replies can confirm a move even when answers alternate. Capacity eviction retires a probe;
  its reply cannot move the peer until another lookup probes it again.
- Only a fresh authenticated datagram from the current destination or a probe resets silence and backoff; the latter
  becomes the new destination. Replays and authentication failures do nothing. Contact cancels pending DNS results;
  their query IDs prevent stale completions from changing routing.
- Combine `route.deadline()` with the protocol's deadline. If a canceled resolver operation still runs, wait for that
  worker before scheduling another lookup; keep processing the protocol and its send deadlines meanwhile.
- A probe copies ciphertext, without another encryption operation or sequence number. Choose the send budget and
  source socket for every active destination's address family. Local send errors do not authenticate an address.

For mosh, wrap either an ordinary or observed client with
`client.roaming(name, address, config, now) -> mosh::Roaming<S, A>`. Pass the source address to its `receive`; its public
`route` handles DNS and destinations, and `deadline` combines protocol and lookup deadlines until closure. Other
client operations remain available. The adapter uses the authenticated sequence frontier, so a fresh partial fragment
also confirms an address, even before a complete sync message arrives. `helper/interop` supplies a live driver with
a background resolver; the pure policy is also usable by Dispatch's sync viewer.

## Observing the pure engine

The optional `observe` feature exposes borrowed `sync::observe::Event` values. Use `Client::observed` or
`Server::observed` with the ordinary constructor arguments followed by a callback. The callback receives the
original config and both state-zero values, every committed local edit (including unchanged edits and queued input
released later), complete receives with their actual result, every poll with its SRTT/RTO and optional instruction,
explicit wake-ups, and shutdown calls. The clock is the operation's supplied monotonic milliseconds. Internal
wake-ups are part of their receive/poll operation, not separate events.

Observers are supplied only at construction: `Client::observed`, `Server::observed` and the generic
`Engine::observed`. There is no late attachment API or runtime attachment tracking. `Client::observed` starts
before its initial resize, which has already happened when ordinary `Client::new` returns. Events borrow only
during the callback: copy or encode data there to retain it. Input clones share a log that later forgets old events;
a recorder should store incremental diffs while each event is available.

Observation runs before any subsequent transport encoding/refusal on send, and after decoded instructions reach the
engine on receive. Bad or partial transport arrivals produce only their explicit engine wake-up. Datagram metadata,
padding length, caller inputs, transport errors and file I/O belong to the caller's recorder, not this interface.
The feature adds no state/message cloning. With it disabled there is no observer storage, allocation or dispatch.
Callbacks are local, matching Input's Rc-backed log; enabling this feature also makes otherwise Send engines local.
Existing constructors and wire behavior are unchanged.

## State and change model

- Each side owns a state and sends it as numbered states; a diff turns one numbered state into another. The receiver
  keeps every state from the sender's floor to the newest, applies each diff to a copy of its base, shows the newest,
  and acknowledges it. Late, duplicated or lost messages are harmless: a diff either applies to a base still held or
  is ignored, and the newest state never goes back.
- `sync::State` is the contract (`diff`, `apply`, `floor`); the engine never looks inside a state.
- `Input` states are prefixes of one shared log, so a state is a length: clones are free, and the log forgets events
  older than the oldest state still in use.
- `Terminal` states carry an "unknown" flag for the server's state 0: the stock client builds its own state 0 at its
  own size, so every diff from such a state starts with a resize and a full redraw (spec 7.4).

## mosh mode's settings

All in `mosh.rs` (`TRANSPORT`, `sync(role)`, `BUDGET` and the constants beside them), none in the generic layers:

| setting                              | stock value                          | where                               |
| ------------------------------------ | ------------------------------------ | ----------------------------------- |
| timestamp width                      | 2 bytes                              | `transport::Config::stamp`          |
| send budget                          | 1252 (IPv4), 1216 (IPv6), 500        | `BUDGET`, `Config::budget`          |
| receive limit                        | 2048 bytes                           | `Config::receive`                   |
| reassembly                           | 4 messages at once (stock: 1)        | `Config::slots`, `Config::message`  |
| initial SRTT, RTO bounds, sample cap | 1000, 50..1000, 5000 ms              | `Config::srtt`, `rto`, `sample`     |
| timestamp echo window, ECN penalty   | 1000, 500 ms                         | `Config::fresh`, `congestion`       |
| key block budget                     | 2^47 blocks                          | `Config::blocks`                    |
| send interval, collection delay      | SRTT/2 in 20..250; 1 (client), 8 ms  | `sync::Config::interval`, `collect` |
| delayed ack, heartbeat, retry window | 100, 3000, 10000 ms                  | `ack`, `heartbeat`, `active`        |
| base choice slack and refinement     | RTO + 100 ms; < 1000 B, <= 99 B more | `slack`, `near`                     |
| sent states, held states             | 32 (drop 16th newest); 1024 + 15 s   | `sent`, `held`                      |
| shutdown                             | 16 sends or 10 s                     | `shutdown`                          |
| decompressed message, padding        | 4 MiB, 0..16 bytes                   | `MESSAGE`, `PADDING`                |
| echo delay, detach, port hop         | 50, 40000, 10000 ms                  | `ECHO`, `DETACH`, `HOP`             |

Reassembly is the one setting where mosh mode departs from stock: a stock receiver keeps one partial message, so
pieces of successive messages arriving interleaved wipe each other out; keeping a few costs a stock sender nothing.
A piece of any id is accepted, older or newer; with every slot taken, the partial message touched longest ago makes
room. One slot completes exactly what stock completes, more slots a superset (test `stock_superset`). Pieces that
contradict each other drop the partial message where stock aborts: two different pieces under one index, or a last
piece below an index already held (a later last piece with a higher index moves the end, as in stock).

## Crypto

- AES-128 runs on AES-NI (x86-64, detected at run time) or the ARMv8 AES instructions (aarch64). There is no
  software fallback: a table-based AES leaks its key through cache timing, so without the instructions
  `Aes128::new` returns `Unsupported`. The key schedule uses the same instructions (no table anywhere).
- OCB follows RFC 7253 for any nonce of 0 to 15 bytes, tags of 1 to 16 bytes and associated data; whole blocks go to
  the cipher eight at a time. Tags are compared in constant time. mosh uses 12-byte nonces, 16-byte tags, no
  associated data.

## Limits

- The caller keeps time, sockets and the screen model; it calls `send` when `deadline` says (or after any input).
- The engine keeps up to 32 sent and 1024 received states: a `Screen` should clone cheaply (copy on write).
- No message goes out over 4 MiB before compression (a stock peer drops larger ones). The client holds input back
  while its diff from the acknowledged state would not fit (`Client::waiting`), so a large paste goes out in parts as
  acknowledgments come. A server screen that does not fit one message makes `send` return `Refused::Large`.
- Decoding is stricter than stock's protobuf library on input no stock sender produces: a known field with the wrong
  wire type, a group, or a field repeated as two partial embedded messages makes the message invalid (stock skips
  the first two and merges the third). Unknown fields are skipped, a repeated field's last value wins.
- Resizes arrive as the client sent them (1 to 65535 each way); clamp them before sizing a screen.
- A client's port hops (`send` returns true) only say when to change source port: opening the new socket, receiving
  on older ones and closing them after 60 s (at most 10, as stock does) is the caller's.
- `Item::Echo` never appears in a server's input.
- Changing local state after `shutdown` is a bug (checked in debug builds).

## Tests

`cargo +stable test`: RFC 7253's vectors and OpenSSL's on random inputs (fast path against an RFC-literal plain one);
zlib's streams in every block type and setting; the spec's worked example decoded layer by layer and replayed by both
roles (all 21 datagrams match in numbers, items and timing); every datagram of the interop captures re-encoded byte
for byte, every message and diff re-encoded byte for byte; every capture replayed into both roles (no drop; every
stock acknowledgment matches); fuzzing of the sync engine and of whole sessions over a network that loses, reorders,
duplicates, truncates and flips bits. aarch64 runs the same suite (under emulation).

## Benchmarks

`taskset -c 6 cargo +stable bench`: real data (every datagram of the interop captures), medians of 9 runs; OCB's
batched path is checked against the plain one on every run. Corpus: 10 sessions, 1956 datagrams (353,332 bytes, 180
on average), 1866 messages (535,379 bytes inflated, 286 on average). One core of a Broadwell Xeon (AES-NI, SSSE3),
`bench` profile.

| benchmark                                     | rate                 | throughput |
| --------------------------------------------- | -------------------- | ---------- |
| receive: decrypt, reassemble, inflate, decode | 420,000 datagrams/s  | 75.9 MB/s  |
| send: encode, deflate, split, encrypt         | 81,300 datagrams/s   | 14.7 MB/s  |
| inflate (messages)                            | 573,000 messages/s   | 164.4 MB/s |
| deflate (messages)                            | 82,200 messages/s    | 23.6 MB/s  |
| AES-128 encrypt, 8 blocks in flight           | 294,000,000 blocks/s | 4708 MB/s  |

### Against what stock mosh uses

Stock mosh 1.4.0 links the system's zlib (1.3.1) and OpenSSL's libcrypto (3.5). Same core, medians of 9 runs.

Compression, on the corpus's messages, against C zlib called as stock calls it (one-shot `compress` at level 6,
`uncompress`), the two alternating run by run; every stream is cross-checked both ways (tool outside this crate,
calling libz directly):

| messages                          | deflate: this crate | C zlib        | inflate: this crate | C zlib     |
| --------------------------------- | ------------------- | ------------- | ------------------- | ---------- |
| under 256 B (1326)                | 3.84 us             | 6.22 us       | 0.20 us             | 0.31 us    |
| 256 B to 1 KiB (530)              | 14.6 us             | 16.7 us       | 3.57 us             | 3.76 us    |
| over 8 KiB (10, 24 KB on average) | 988 us              | 1054 us       | 101 us              | 112 us     |
| all (535,379 bytes)               | 23.5 MB/s           | 19.4 MB/s     | 167.6 MB/s          | 149.4 MB/s |
| compressed size                   | 278,593 bytes       | 279,004 bytes |                     |            |

OCB, a whole AEAD operation per message (nonce, data, tag) against `openssl speed -aead -evp aes-128-ocb`:

| plaintext | seal: this crate | open: this crate | OpenSSL   |
| --------- | ---------------- | ---------------- | --------- |
| 64 B      | 306 MB/s         | 495 MB/s         | 127 MB/s  |
| 180 B     | 605 MB/s         | 806 MB/s         | 326 MB/s  |
| 1228 B    | 1697 MB/s        | 1682 MB/s        | 1505 MB/s |

(The seal column includes the per-run check against the plain path.)

Whole client, live on loopback: a stock `mosh-server` running `seq 1 3000000` sends about 280 datagrams; the stock
`mosh-client` spends 84 to 92 ms of CPU on them, this crate's client (with a screen that only counts bytes) 12.7 to
12.9 ms including its socket calls. The stock client also emulates and redraws its terminal, so this bounds the
protocol's share rather than isolating it; the per-part comparisons above are the like-for-like ones.
