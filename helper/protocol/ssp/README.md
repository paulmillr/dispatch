# ssp: mosh's protocol, both roles, without I/O

A Rust implementation of the wire protocol of [mosh](https://mosh.org) (its state synchronization protocol), for the
client role (talking to a stock `mosh-server`) and the server role (serving a stock `mosh-client`). It is the protocol
only: no sockets, no clock, no processes, no terminal emulator. It was written from the specification in `spec.md` and
the RFCs it cites, without mosh's source, and is tested byte for byte against captures of stock mosh 1.4.0.

- Input: received datagrams (with their source address and ECN mark), local changes (keys and resizes, or screen
  changes), and the current time in milliseconds of a monotonic clock.
- Output: datagrams to send, the next deadline, the peer's newest state, and connection facts (last heard, last contact,
  last round trip, RTT and RTO, datagram counts for loss, shutdown status, when to change source port).
- Zero dependencies, stable Rust, edition 2024. AES runs on the CPU's AES instructions only (see Crypto).

## Layers

The lower layers know nothing about mosh's messages or terminals. Every limit and timer of stock mosh is a parameter
that mosh mode (`mosh.rs`) sets, and encryption (`Aead`) and compression (`Codec`) are traits it fills with AES-128-OCB
and zlib. Dispatch's own UDP protocol (`helper/udp`) uses the crypto and datagram parts with its own messages, and zstd.

| layer | files | spec | does |
| --- | --- | --- | --- |
| crypto | `aes.rs`, `ocb.rs` | 3.2 | AES-128 (`Cipher` trait, hardware only), OCB per RFC 7253 |
| codecs | `codec.rs`, `zlib.rs`, `zlib/*`, `proto.rs` | 4, 5 | `Codec` trait; zlib inflate (output limit) and deflate; protobuf |
| datagrams | `datagram.rs` | 3 | `Aead` trait; header, sequence numbers, timestamps and their echo, RTT |
| fragments | `fragment.rs` | 4 | split messages into datagrams, reassemble several messages at once |
| transport | `transport.rs` | 3, 4 | messages (opaque bytes) to datagrams and back; follows a roaming client |
| sync | `sync.rs` | 6 | state numbers, acks, sent and held states, timers, shutdown (`State`) |
| mosh mode | `mosh.rs`, `mosh/*` | 2, 5, 7, 9 | constants, connect line, sync message, diff items, input and terminal states, sessions |
| roaming | `roam.rs`, `mosh/roaming.rs` | 3.9 | when to look a silent server's name up, where to send |
| path size | `mtu.rs` | | the largest datagram the path carries (used by `helper/udp`, not by mosh mode) |

The caller brings its screen model as a `mosh::Screen` (`size`, `resize`, `feed` for the client role, `draw` for the
server role). `sync::State` (`diff`, `apply`, `floor`) is what the engine synchronizes; it never looks inside a state.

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

`server.screen(now)` opens the screen for change; when the edit ends, a change from the last sent state starts the 8 ms
collection delay, and an edit that changes nothing does not (so the screen can be written on every pty read).

Ending a session, as a stock server and client do:

- `shutdown(now)`: the application ended (server) or the user quit (client). The local state is frozen and the shutdown
  exchange runs: the peer's acknowledgment ends it cleanly. After 16 shutdown messages the session decides at its next
  wake-up (the next datagram to arrive, or the time the next message would be due): clean only if that datagram is the
  acknowledgment, else it gives up (`Closed { clean: false }`; stock clients then warn that the server may still be
  running); 10 s at most. A server with nobody to tell (no client heard yet, or detached) keeps the exchange pending,
  sending nothing, and runs it at once if a client is heard within the 10 s.
- `stop(now)`: a stop request (a signal). Like `shutdown`, but a server ends at once, without the exchange, when there
  is nobody to tell (no client heard yet, or detached) or when an exchange already runs (a second request); a client
  ignores further requests while its shutdown runs.
- Keep calling `send` at `deadline` (it includes the give-up time) until `status(now)` is `Closed`, then exit.

## Server roaming

`roam::Roam<A>` is the policy for a server whose address changes (`A`: any address type with `Clone + Eq`). It does no
I/O: give it milliseconds, resolver results and whether a datagram was fresh.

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

- Pass the bootstrap's resolved SSH `HostName`, or `None` for a literal address, which never asks DNS.
- Nothing is looked up while replies arrive. After silence, completed lookups back off exponentially between the bounds.
  A DNS error is an empty answer, and one query is pending at a time.
- DNS adds up to `probes` destinations beside the current one, the latest answer first, then earlier probes while there
  is room. An empty or current-only answer keeps the probes, so a late reply can still confirm a move. A probe dropped
  for room cannot move the peer until a later lookup names it again.
- Only a fresh authenticated datagram, from the current address or a probe, resets silence and backoff. From a probe it
  makes that address the destination. Replays and failed authentication do nothing, DNS alone never moves the
  destination, and a completion that contact made stale is ignored by its id.
- A probe copies ciphertext: no second encryption and no new sequence number. The send budget and source socket must
  suit every active destination's address family.
- Combine `route.deadline()` with the protocol's deadline. When a canceled lookup still runs, wait for its worker before
  the next one, and keep the protocol going meanwhile.

For mosh, `client.roaming(name, address, config, now)` wraps a client as `mosh::Roaming`: pass the source address to its
`receive`. Its `deadline` covers both. A fresh partial fragment confirms an address too. `helper/interop` has the live
driver.

## Observing the pure engine

The optional `observe` feature lends `sync::observe::Event` values to a callback given at construction
(`Client::observed`, `Server::observed`, `Engine::observed`; there is no attaching later). It sees the config and both
state-zero values, every local edit, receive, poll, wake-up and shutdown call, on the caller's clock.

- Events borrow only during the callback: copy what you keep. A recorder stores diffs as they come, since clones of an
  input state share a log that later forgets old events.
- Bad or partial datagrams show only as a wake-up. Datagram metadata, padding, transport errors and file I/O are the
  caller's to record.
- With the feature on, engines are no longer `Send`. With it off there is no storage, allocation or dispatch.

## State and change model

- Late, duplicated or lost messages are harmless (spec 6.8, 6.9): a diff applies to a base still held or is ignored.
- `Input` states are prefixes of one shared log, so a state is a length and clones are free. The log forgets events
  older than the oldest state still in use.
- `Terminal` states carry an "unknown" flag for the server's state 0: the stock client builds its own state 0 at its own
  size, so every diff from such a state starts with a resize and a full redraw (spec 7.4).

## mosh mode's settings

All in `mosh.rs` (`TRANSPORT`, `sync(role)`, `BUDGET` and the constants beside them), none in the generic layers. They
are stock's values but for:

- **Reassembly**: 4 messages at once where stock keeps one, so interleaved pieces of successive messages do not wipe
  each other out. It costs a stock sender nothing. A piece of any id is accepted; with every slot taken, the partial
  message touched longest ago makes room. More slots complete a superset of what stock completes (test
  `stock_superset`).
- **Contradicting pieces** (two different ones under one index, a last piece below an index already held) and empty
  pieces that are not the last drop the message, where stock aborts on the contradiction.
- **Held states**: at the limit of 1024 only a newer state is accepted, and the oldest state other than the current base
  is evicted, at most once every 15 seconds.
- **Resizes** outside 1 to 4096 a side or over 262,144 cells make the diff invalid (spec 7.1).

## Crypto

- AES-128 runs on AES-NI (x86-64, detected at run time) or the ARMv8 AES instructions (aarch64). There is no software
  fallback: a table-based AES leaks its key through cache timing, so without the instructions `Aes128::new` returns
  `Unsupported`. The key schedule uses the same instructions (no table anywhere).
- OCB follows RFC 7253 for any nonce of 0 to 15 bytes, tags of 1 to 16 bytes and associated data; whole blocks go to the
  cipher eight at a time. Tags are compared in constant time. mosh uses 12-byte nonces, 16-byte tags, no associated
  data.

## Limits

- The caller keeps time, sockets and the screen model; it calls `send` when `deadline` says (or after any input).
- The engine keeps up to 32 sent and 1024 received states: a `Screen` should clone cheaply (copy on write).
- No message goes out over 4 MiB before compression (a stock peer drops larger ones). The client holds input back while
  its diff from the acknowledged state would not fit (`Client::waiting`), so a large paste goes out in parts as
  acknowledgments come. A server screen that does not fit one message makes `send` return `Refused::Large`.
- Decoding is stricter than stock's protobuf library on input no stock sender produces: a known field with the wrong
  wire type, a group, or a field repeated as two partial embedded messages makes the message invalid (stock skips the
  first two and merges the third). Unknown fields are skipped, a repeated field's last value wins.
- A client's port hops (`send` returns true) only say when to change source port: opening the new socket, receiving on
  older ones and closing them after 60 s (at most 10, as stock does) is the caller's.
- `Item::Echo` never appears in a server's input.
- Changing local state after `shutdown` is a bug (checked in debug builds).

## Tests

`cargo +stable test`: standard vectors, the spec's worked example and every interop capture byte for byte, both roles
over a network that loses, reorders, duplicates, truncates and flips bits.

## Benchmarks

`cargo +stable bench` runs on the interop captures. Against what stock mosh uses, on one Xeon core with AES-NI: deflate
and inflate are at least as fast as C zlib 1.3.1 at the same compressed size, and OCB is faster than OpenSSL 3.5, most
of all on small datagrams.
