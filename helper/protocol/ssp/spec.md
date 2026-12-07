# Mosh-compatible state synchronization protocol: specification

## 0. About this document

- What it covers: everything needed to build either side of a session that interoperates with stock mosh.
  - client role: talk to a stock `mosh-server` (released version 1.4.0; older 1.3.2 where it differs);
  - server role: serve a stock `mosh-client`.
- How it is organized: layers, bottom to top. The lower layers are generic and say nothing about terminals.
  - section 2: bootstrap (starting the server over ssh, the connect line, the key);
  - section 3: datagram layer (encryption, sequence numbers, timestamps, RTT, addresses, sizes);
  - section 4: message layer (compression, fragments);
  - section 5: sync message (the one message type that travels in every reassembled message);
  - section 6: sync rules (state numbers, diffs, acknowledgments, timers, shutdown), for any state type;
  - section 7: mosh's two state types (user input stream, terminal state);
  - section 8: host output (the screen model and the exact escape sequences inside terminal diffs, and how the
    stock client draws them);
  - section 9: client input (keys, resizes);
  - sections 10 and 11: what a stock client expects from a server, and a stock server from a client;
  - section 12: client-side features that are not on the wire;
  - section 13: summary of mosh's own limitations; section 14: version differences;
  - section 15: checklists for both roles; section 16: worked example.
- Every rule carries one of three tags:
  - **[wire]**: a format or constant both sides must agree on byte for byte;
  - **[peer]**: a behavior a stock peer depends on; skip it and the stock peer warns, stalls, misrenders or aborts;
  - **[choice]**: mosh's own choice or limitation; a new implementation may do otherwise without breaking a stock
    peer (the safe range is given where it matters).
- Terms:
  - client / server: the two roles; peer: the other side; datagram: one UDP payload;
  - message: the bytes carried by one or more fragments after reassembly and decompression;
  - state: a value one side synchronizes to the other (user input, or a terminal screen);
  - state number: the 64-bit number naming one state; diff: bytes turning one numbered state into another;
  - pen: the terminal's current text attributes (what the next printed character gets);
  - pending wrap: the terminal condition after printing into the last column, before the next character wraps.
- Numbers on the wire are big-endian unless they are protobuf varints. Times are milliseconds of a monotonic
  clock. "Stock" means unmodified mosh binaries.
- Referenced standards (not restated): RFC 7253 (OCB), RFC 1950 (zlib), RFC 1951 (deflate), RFC 4648 (base64),
  RFC 6298 (RTT estimation, for comparison), the protobuf binary wire format (varints, length-delimited fields),
  ECMA-48 and xterm control sequences.

## 1. Layers at a glance

| layer        | carries                                                                          | section |
| ------------ | -------------------------------------------------------------------------------- | ------- |
| bootstrap    | ssh starts the server; server prints port and key                                | 2       |
| datagram     | AES-128-OCB, direction bit, sequence number, two 16-bit timestamps, one fragment | 3       |
| message      | zlib-compressed message split into fragments                                     | 4       |
| sync message | version, base state, target state, ack, floor, diff, padding                     | 5       |
| sync rules   | numbering, acks, retransmission, heartbeats, shutdown                            | 6       |
| state types  | client to server: input events; server to client: terminal state                 | 7       |
| host output  | escape sequences inside terminal diffs                                           | 8       |

- The datagram, message and sync layers are generic: any pair of state types can ride on them.
- Each direction is an independent one-way flow of states; each datagram also carries the acknowledgment for the
  other flow.

## 2. Bootstrap

### 2.1 How the stock wrapper starts a session

- The `mosh` wrapper (a script on the client machine) does, in order:
  1. runs `mosh-client -c` locally; it prints the number of colors of the local terminal (terminfo `colors`);
  2. runs ssh with `-n -tt` (no stdin, force a remote pseudo-terminal), plus, by default, `-S none` and a
     `ProxyCommand` pointing back at the wrapper (see 2.6), then the remote command;
  3. reads ssh's output line by line until it sees the connect line (2.4); passes other lines to the user;
  4. starts `mosh-client` with the key in the environment (2.8) and the server address and port as arguments.
- The remote command is one string for the remote login shell: `mosh-server` followed by its arguments, each
  argument wrapped in single quotes (a single quote inside an argument is written as `'\''`). Example of what the
  stock wrapper sends: `mosh-server 'new' '-c' '256' '-s' '-l' 'LANG=en_US.UTF-8'`.
  - `-c COLORS`: the count from step 1. **[choice]** Only exactly 256 makes the server set `TERM=xterm-256color`;
    any other value (8, 16, 88, or a large truecolor count) gives `TERM=xterm`.
  - `-s`: bind to the address the ssh connection arrived on (default unless the user picks `--bind-server`).
  - `-p PORT` or `-p LOW:HIGH`: only when the user asked for a port.
  - `-l NAME=VALUE`: one per locale variable set on the client: `LANG LANGUAGE LC_CTYPE LC_NUMERIC LC_TIME
LC_COLLATE LC_MONETARY LC_MESSAGES LC_PAPER LC_NAME LC_ADDRESS LC_TELEPHONE LC_MEASUREMENT LC_IDENTIFICATION
LC_ALL`.
  - `-- COMMAND ARGS...`: only when the user gave a command.
- Why `-tt`: the server reads its initial window size from its standard input when that is a terminal (2.7), so
  the first screen matches the client. Without a remote pty the server starts at 80x24 and the server's standard
  input is not a terminal.
- A new client may start the server any way it likes **[choice]**, as long as the server gets the arguments it
  needs and the client parses the connect line. Recommended: ssh with a remote pty of the client's size, or no pty
  and an initial client state sized 80x24 (see 7.4).

### 2.2 mosh-server command line [wire]

- Form: `mosh-server new [-s] [-v] [-i LOCALADDR] [-p PORT[:PORT2]] [-c COLORS] [-l NAME=VALUE] [-- COMMAND...]`.
  - `-i ADDR`: numeric local address to bind; `-s`: use the local address taken from `SSH_CONNECTION` (its third
    word; a leading `::ffff:` is stripped); with neither, bind to any address.
  - `-p`: one port, or a range `LOW:HIGH` (LOW not 0, LOW <= HIGH). Default range 60001 to 60999.
  - `-c COLORS`: decimal integer, see 2.1. `-l`: may repeat. `-v`: verbose (keeps stdio open, logs to stderr).
  - `-@ ARG`: accepted and ignored. Unknown options print a usage line and are otherwise ignored.
  - `--` must precede a command; everything after it is the command and its arguments.
  - `--help` / `-h` and `--version` print and exit.
- Legacy forms (still accepted): no arguments; `mosh-server ADDR`; `mosh-server ADDR PORT`.
- Without a command the server runs the user's shell (`$SHELL`, else the password database, else `/bin/sh`) as a
  login shell (argument zero prefixed with `-`) and prints the message of the day; with a command it does neither.

### 2.3 Locale and environment of the session

- The server needs a UTF-8 character set. If its own locale is not UTF-8, it clears its locale variables, applies
  the `-l` assignments and checks again; if still not UTF-8 it prints an explanation (and the output of `locale`)
  to stderr and exits without a connect line. **[peer]** A client that cannot guarantee a UTF-8 remote locale
  should pass its locale with `-l` (for example `-l LANG=C.UTF-8`).
- The child process (shell or command) gets **[choice]**:
  - `TERM=xterm-256color` if `-c 256`, else `TERM=xterm`;
  - `NCURSES_NO_UTF8_ACS=1` (curses draws lines with Unicode, not DEC graphics, which mosh does not support);
  - `STY` removed; working directory `$HOME` (and `PWD` set to it);
  - a new pty with the UTF-8 input flag set, and the initial window size (2.7).
- Server environment variables (read by `mosh-server` itself) **[choice]**:
  - `MOSH_SERVER_NETWORK_TMOUT=SECONDS`: if no new client state arrived for that long, the server shuts down
    (in effect it ends almost at once, see 6.11);
  - `MOSH_SERVER_SIGNAL_TMOUT=SECONDS`: on `SIGUSR1` the server shuts down only if the client has been silent that
    long; unset or 0 means `SIGUSR1` always shuts down. Invalid or negative values are ignored with a warning.

### 2.4 The connect line [wire]

- When its standard input is a terminal, the server first writes CR LF LF; through a pty with output processing
  this arrives as `\r\r\n\r\n`. Without a terminal nothing is written before the connect line.
- Then exactly: `MOSH CONNECT <port> <key>` and a line feed (arrives as CR LF through a pty).
  - `<port>`: decimal UDP port the server bound; `<key>`: 22 characters (2.5).
- Then the server detaches (2.7): the parent prints a copyright banner and `[mosh-server detached, pid = N]` to
  stderr and exits. With `-tt` stderr is the same pty, so those lines follow in the same stream.
- How the stock wrapper parses: per line (CR stripped by the pattern), the first line starting with `MOSH CONNECT `
  (that prefix ends with one space) must continue with: decimal digits, one space, exactly 22 characters from
  `A-Z a-z 0-9 + /`, optional trailing white space. Anything else on such a line is an error. All other lines are
  shown to the user.
- Other lines the stock wrapper recognizes: `MOSH IP <addr>` (from its own proxy, 2.6) and
  `MOSH SSH_CONNECTION <4 words>` (2.6). A second `MOSH IP` is an error.
- Recommended client parsing **[choice]**: accept CR before LF; ignore all other lines; stop at the first valid
  connect line; fail if ssh exits first ("server not installed" is the common cause).

### 2.5 The key [wire]

- 16 random bytes, the AES-128 key for both directions.
- Text form: standard base64 (RFC 4648 section 4 alphabet) of the 16 bytes, with the two trailing `=` removed:
  always 22 characters. The last character carries 2 key bits followed by 4 zero bits, so it is one of `A Q g w`.
- The stock client rejects a key that is not exactly 22 characters, contains other characters, or does not
  re-encode to the same text (non-zero padding bits).
- The stock client reads the key from the environment variable `MOSH_KEY` and removes the variable.

### 2.6 Which address the client uses

- The UDP server address is the address the ssh connection reached **[choice]**. The stock wrapper finds it one of
  three ways:
  - default ("proxy"): the wrapper is ssh's `ProxyCommand`; it resolves the host, connects the TCP stream itself,
    and prints `MOSH IP <numeric address>` on stderr, which reaches the wrapper through ssh's output;
  - "remote": the remote command is prefixed with a shell snippet printing a newline and then
    `MOSH SSH_CONNECTION <client-ip> <client-port> <server-ip> <server-port>`; the server address is the
    `<server-ip>` word;
  - "local": the wrapper resolves the host name itself and uses the first address.
- A new client that runs ssh itself already knows the address it connected to.

### 2.7 Detaching and starting the shell

- After printing the connect line the server forks; the child continues as the server, ignores `SIGHUP` and
  `SIGPIPE`, and (unless `-v`) points its stdin, stdout and stderr at `/dev/null`. ssh can then exit.
- Initial screen size: the size of the server's standard input terminal if it has one with non-zero size, else
  80 columns by 24 rows. The shell's pty gets that size.
- The shell process is created at once but held until the first new client state arrives **[peer]**:
  - 1.4.0 releases it by writing one line feed into the pty. The shell consumes it, but the pty echo moves the
    cursor down one line: every 1.4.0 session starts with the cursor on row 2 (the first host output contains that
    line feed, see section 16);
  - later, unreleased source releases it through a private pipe, with no visible line feed.
- If no client state arrives within 60 s of start, the server prints a notice and exits **[peer]**.

### 2.8 Stock client invocation

- `mosh-client [-# 'ARGS'] [-v] ADDRESS PORT`; `-#` carries the wrapper's own command line for display and is
  ignored; `mosh-client -c` prints the color count; `--help`, `--version`.
- Environment it reads:
  - `MOSH_KEY` (required, 2.5);
  - `MOSH_PREDICTION_DISPLAY`: `adaptive` (default when unset), `always`, `never`, `experimental`; anything else
    is an error;
  - `MOSH_PREDICTION_OVERWRITE=yes`: predictions overwrite instead of insert;
  - `MOSH_TITLE_NOPREFIX` (any value): do not prefix the window title with `[mosh] `;
  - `MOSH_ESCAPE_KEY`: one character becomes the escape key; empty disables it; Ctrl-C, Ctrl-D, Ctrl-J, Ctrl-L and
    Ctrl-M (and anything else invalid) fall back to the default Ctrl-^;
  - `MOSH_NO_TERM_INIT` (any value): do not switch the local terminal to its alternate screen;
  - `TERM` and the terminfo database, for drawing on the local terminal.
- The client needs a UTF-8 locale and refuses to start otherwise.

## 3. Datagram layer (generic)

### 3.1 Layout [wire]

| bytes    | content                                                                                                                      |
| -------- | ---------------------------------------------------------------------------------------------------------------------------- |
| 0..7     | nonce tail: 64-bit big-endian; bit 63 = direction (1 = server to client, 0 = client to server); bits 0..62 = sequence number |
| 8..8+n-1 | ciphertext of the n-byte plaintext                                                                                           |
| last 16  | OCB authentication tag                                                                                                       |

- Minimum length 28 (8 + 16 + the 4 bytes of timestamps); the stock receiver drops anything shorter.

### 3.2 Encryption [wire]

- AES-128 in OCB mode per RFC 7253, tag length 128 bits, nonce length 96 bits.
- Nonce = 4 zero bytes followed by the 8 nonce-tail bytes of 3.1. Associated data: none (empty).
- One key (2.5) for both directions; the direction bit keeps the two directions' nonces apart.
- What is authenticated: the plaintext, and the nonce tail through the nonce. Nothing else (not the source
  address).

### 3.3 Sequence numbers [wire]

- Each sender starts at 0 and adds 1 per datagram it sends, retransmissions included. A (key, direction, sequence)
  triple is never used twice; reuse breaks OCB.
- 63 bits; it never wraps in practice (the block limit below ends a session long before).
- A stock sender ends the session after it has encrypted 2^47 16-byte blocks **[choice]**, a conservative
  margin for OCB's limits (both directions share one key, so each side stops at half the 2^48 limit). A new
  implementation must stop somewhere at or below that.
  - What counts: each datagram the side encrypts adds ceil(plaintext length / 16), the plaintext being the 4
    timestamp bytes plus the fragment (datagram length - 24). The tag and decryptions do not count. The total runs
    for the whole session, across client port hops.
  - When the total would reach 2^47, the stock sender does not send that datagram and ends the session with a fatal
    error.

### 3.4 Plaintext [wire]

| bytes | content                                                                                           |
| ----- | ------------------------------------------------------------------------------------------------- |
| 0..1  | timestamp: sender's clock in ms, modulo 65536                                                     |
| 2..3  | timestamp reply: a timestamp received from the peer, corrected for the time it was held, or 65535 |
| 4..   | one fragment (section 4)                                                                          |

- 65535 means "no value" in both fields. A sender whose clock modulo 65536 is exactly 65535 sends 0 instead.
- Timestamp reply rules **[peer]** (a stock peer measures its RTT only from these replies; a peer that never
  replies leaves the stock side at its initial 1000 ms estimate: screen updates at most every 250 ms, retransmits
  after more than a second):
  - the receiver remembers the timestamp of the last in-order datagram (3.6) and when it arrived;
  - on its next send, if that was less than 1000 ms ago, it sends remembered value + ms held (modulo 65536) and
    forgets it; so each received timestamp is echoed at most once, and only fresh ones are echoed;
  - otherwise it sends 65535.
  - Stock does not adjust a computed reply that happens to equal 65535: it goes out as 65535 and the peer reads it
    as "no value" (one RTT sample lost). Sending 0 instead (a 1 ms error) works equally well **[choice]**.
- Explicit congestion notification **[choice]**: stock sockets mark outgoing packets ECT(0) (IP TOS 0x02). If an
  accepted datagram arrived with CE (both ECN bits set), the receiver subtracts 500 from the remembered timestamp
  before echoing it; the peer then measures a round trip 500 ms longer and slows its frame rate.

### 3.5 Round-trip time [choice, stock behavior]

- On an in-order datagram whose reply field is not 65535: sample R = (own current 16-bit timestamp - reply)
  modulo 65536, in ms. The own timestamp is the value the receiver would send now, so 65535 reads as 0 there too
  (a sample taken in that millisecond is 1 ms larger) **[choice]**. Samples of 5000 or more are ignored (for
  example after the process was stopped).
- First sample: SRTT = R, RTTVAR = R / 2. Later samples: RTTVAR = 3/4 RTTVAR + 1/4 |SRTT - R|, then
  SRTT = 7/8 SRTT + 1/8 R. Before any sample: SRTT = 1000, RTTVAR = 500. Real numbers, not integers.
- Retransmission timeout RTO = ceil(SRTT + 4 RTTVAR), clamped to 50..1000 ms **[choice]** (the clamp is mosh's;
  RFC 6298 uses a 1 s minimum).
- SRTT and RTO drive the sync timers (6.6).

### 3.6 Receiving [peer]

- Drop: longer than the receive buffer (2048 bytes **[choice]**); shorter than 28; tag check fails; direction bit
  equal to the receiver's own sending direction (stops a peer's own datagrams being reflected back).
- In-order test: let E be one more than the highest sequence number accepted so far (0 at start).
  - sequence >= E: in order. Set E = sequence + 1; remember the timestamp (3.4); take an RTT sample (3.5); record
    "last heard" = now; the server also takes the datagram's source address as the peer address (3.7).
  - sequence < E: late or duplicate. The fragment still goes up to the message layer, but nothing above is
    updated (a replayed datagram can neither skew the RTT nor move the server's peer address).
- There is no replay rejection at this layer: a late or replayed datagram's content is passed up; the sync layer
  makes that harmless (6.9).

### 3.7 Addresses and roaming

- Server [peer]:
  - starts with no peer address and sends nothing until a datagram authenticates;
  - after each in-order authenticated datagram, sends to that datagram's source address and port (the client may
    roam: new address, new port, NAT rebinding);
  - "detach" **[choice]**: if, right after a send, the last in-order datagram is older than 40 s, the server stops
    sending. The check runs after every datagram, so once it triggers the rest of a message of several fragments is
    not sent (sending the whole message first is fine). While detached it sends nothing at all: no data, no acks, no
    heartbeats; it uses no sequence numbers and adds no states to its sent list. Its screen state keeps changing, and
    its sync timers come due without firing. It keeps receiving: any in-order authenticated datagram re-attaches it to
    that datagram's source, and because its ack timer is overdue it sends at once: a diff from its newest acknowledged
    state (after processing any ack the client sent), since all unacknowledged states are older than RTO + 100 ms
    (6.5). A stop signal while detached ends the server at once, without the shutdown exchange; the application ending
    while detached does not (6.13).
- Client:
  - sends from one UDP socket to the server's address and port from the connect line;
  - port hop **[choice]**: right after a send, if more than 10 s have passed since it chose its current socket
    and more than 10 s since the last round-trip success (reported by the layer above; for mosh see 6.4), it
    opens a new socket (new source port) and sends
    from it from then on. Before any round-trip success the hop condition holds, so a client that never hears back
    hops every 10 s. Because the check runs only after a send, an idle client hops at its next heartbeat (up to 3 s
    later; verified on stock 1.4.0);
  - it keeps receiving on its older sockets; once the newest socket has been in use for 60 s, all older ones are
    closed; never more than 10 sockets.
- Why port hops exist: a NAT may drop the mapping or the path may change; a new source port forces a new mapping.
  A server must therefore accept the same session from any address and port **[peer]**.

### 3.8 Sizes

- Send budget per datagram (whole UDP payload) **[choice]**:
  - IPv4: 1280 - 28 = 1252 bytes; IPv6: 1280 - 64 = 1216 bytes (both assume a 1280-byte path);
  - 500 bytes before the address family is known, and permanently after a send fails with "message too long".
- The stock sender clears the IPv4 don't-fragment flag (path MTU discovery off) **[choice]**.
- Receive buffer: 2048 bytes; larger datagrams are dropped **[peer]**: never send more than 2048 to a stock peer.

### 3.9 Server address changes [choice, client extension]

- Retain the name the bootstrap connected to; an endpoint configured as a literal has no name to resolve again.
- After a configurable interval without a fresh authenticated datagram, resolve that name in the background; never
  re-resolve while the address still answers. Failed authentication and replays are silence too.
- Keep the current destination and copy subsequent datagrams, unchanged, to a bounded set of distinct new addresses.
  Prefer the latest DNS answer, then retain prior probes in their previous order up to the configured limit. Empty
  answers and answers naming only the current destination do not erase probes. DNS cannot choose the current
  destination. Local socket errors cannot confirm one.
- The first fresh authenticated datagram from a probe makes it the current destination and retires the probes.
  Contact at the current destination also retires probes. Both reset silence and resolver backoff.
- Allow one pending query, tag it so stale completions after contact are ignored, and back off exponentially between
  configurable bounds after completed queries. An empty answer represents resolver failure. A delayed reply from a
  retained probe can still move the destination after a later lookup, including when a name alternates between old
  and new addresses. A probe evicted for capacity cannot move it; that address may be probed by a later query.
- Encryption and sequence numbers are unchanged: probes duplicate an already sealed datagram, never encrypt a second
  plaintext under its nonce. The state synchronization layer and its numbered states continue without a restart.
- This client extension cannot make a server bound to its old local address listen on its new one. A server that
  should survive a local address change binds a wildcard; stock server behavior must be measured for its bind mode.

## 4. Message layer: compression and fragments (generic)

### 4.1 Building a message [wire]

- The layer above hands down one message (opaque bytes; for mosh, the sync message of section 5). The sender
  compresses it as one zlib stream (RFC 1950 wrapper around RFC 1951 deflate; stock uses one-shot compression at
  the default level, header bytes `78 9C`), then splits the compressed bytes into fragments. The receiver hands
  the decompressed bytes back up.
- Fragment payload size: send budget - 12 (nonce tail and timestamps) - 16 (tag) - 10 (fragment header); 1214 bytes
  for IPv4. Every fragment but the last is full **[choice]**.
- One fragment per datagram.

### 4.2 Fragment format [wire]

| bytes | content                                                   |
| ----- | --------------------------------------------------------- |
| 0..7  | message id, 64-bit big-endian                             |
| 8..9  | bit 15: last fragment; bits 0..14: fragment index, from 0 |
| 10..  | a slice of the compressed message                         |

- At most 32768 fragments per message (index 0..32767); stock aborts beyond that.
- Message id: starts at 1 and increases by 1 per new message. The stock sender keeps the previous id when it
  resends a message whose version, base, target, ack, floor and padding are identical and whose budget is
  unchanged; because the padding is random on every send, in practice every send gets a new id **[choice]**.
  Receivers may only assume: same id means same message.

### 4.3 Reassembly

- Stock receivers keep one message in progress **[choice]**:
  - a fragment with an id different from the one in progress, older or newer, discards the partial message and
    starts a new one;
  - a fragment already present is ignored; a message is complete when the last fragment and all indexes below it
    are present;
  - then it is decompressed and parsed, and the in-progress buffer is cleared.
- Consequence: fragments of two messages interleaved, or a late fragment of an older message, lose the partial
  message. Recovery is left to retransmission (6.6). A new receiver may keep several partial messages
  **[choice]**; to complete every message a stock receiver would complete, it must accept a fragment of any id,
  including one older than every partial message it holds (stock starts a new message for it). It must still
  treat a complete message as possibly old or duplicated.
- Decompressed size limit: 4 MiB (4,194,304 bytes); stock drops a larger message **[peer]**. Never send a
  message larger than that before compression: a stock sender would send it, and a stock receiver would drop
  every copy.
- Compressed size: stock receivers set no limit of their own; only the fragment count bounds it (32768 fragments
  of at most 2010 bytes, about 64 MiB). A stock sender cannot produce more than 4 MiB of compressed output (the
  send fails without a fatal error and nothing goes out). So a receiver limit at or above 4 MiB, for example
  zlib's worst-case bound for 4 MiB of input, never rejects a stock message **[choice]**.
- Stock peers abort (process exit) on some malformed input that passed authentication **[peer]**: a fragment
  shorter than 10 bytes; decompressed bytes the layer above cannot parse; two different fragments with the
  same id and index; a last fragment whose index is below an index already held (a later last fragment with a
  higher index is accepted and becomes the end). Only a buggy peer holding the key
  can trigger these, but a new sender must never produce them.

## 5. Sync message [wire]

- Protobuf binary encoding (proto2). Stock senders write all seven fields, in field-number order, including zero
  and empty values. Receivers must accept fields in any order, treat a missing field as 0 or empty, and skip
  unknown fields.
- How stock peers parse, here and in the diffs of section 7 (protobuf library 3.21, the version stock 1.4.0 links;
  verified with a test program) **[peer]**:
  - a known field with an unexpected wire type is treated as an unknown field: skipped, so the field reads as
    absent (a version field sent with the wrong type therefore reads as 0, and the message is dropped as a wrong
    version);
  - an invalid wire type (6 or 7), or a field running past the end, makes the whole message unparseable; stock
    peers abort on that (4.3);
  - a field that appears twice: the last value wins; for an embedded message the occurrences are merged.
- A new receiver may be stricter (reject the message) **[choice]**; stock senders never produce any of these.

| field | type          | name here | meaning                                                                      |
| ----- | ------------- | --------- | ---------------------------------------------------------------------------- |
| 1     | uint32 varint | version   | protocol version, always 2                                                   |
| 2     | uint64 varint | base      | number of the state the diff applies to                                      |
| 3     | uint64 varint | target    | number of the state the diff produces; 2^64-1 means "I am shutting down"     |
| 4     | uint64 varint | ack       | newest state number of the other flow this sender has received in order      |
| 5     | uint64 varint | floor     | oldest of the sender's states the receiver must keep; it may drop older ones |
| 6     | bytes         | diff      | state-type specific (section 7); empty means "no change"                     |
| 7     | bytes         | padding   | 0 to 16 random bytes of random length; ignored by receivers                  |

- Version: a stock peer drops a message whose version is not 2 and logs or shows an error **[peer]**. Version 2
  has been used by every release since 1.0 (2012), when echo acknowledgments were added.
- 2^64-1 is a 10-byte varint (`ff ff ff ff ff ff ff ff ff 01`).

## 6. Sync rules (generic)

### 6.1 Model

- Each side owns a local state that changes over time and synchronizes it to the peer; it also receives the
  peer's state. The two flows are independent; every sync message carries data for one flow and the ack for the
  other.
- States are values, not streams: a receiver that has state 5 and gets a diff from 5 to 9 never needs 6 to 8.
- State 0 is the initial state both sides agree on without sending it (7.4).

### 6.2 Numbering [peer]

- The sender numbers each new state it sends; numbers must strictly increase (stock adds 1 each time). A stock
  receiver stores a state whose number is not above its newest one, but never shows or acknowledges it (6.8).
- One number always means one content: never send different contents under a number already sent.
- A message without changes (empty diff, used as ack and heartbeat) also takes a new number **[peer]**: the stock
  client's "last contact" timer (10.1) only counts new state numbers.
- Resending the newest state reuses its number.
- 2^64-1 is reserved for shutdown (6.11).

### 6.3 Sender memory

- The sender keeps a list of states it sent: number, time of last send, content. The oldest entry is always the
  newest state the peer acknowledged (at start: state 0).
- Cap **[choice]**: right after appending a state, if the list holds 33 entries, the stock sender removes the
  entry 16th from the newest end (the newest counting as 1st; position 17 counting the oldest as 0), leaving 32.
  Diffs only ever start from the oldest or the newest entry (6.5), so removal never breaks a diff.

### 6.4 Processing an acknowledgment [peer]

- For every complete received message (also duplicates and out-of-order ones): if its ack names a state in the
  sent list, drop all entries numbered below it, so that state becomes the oldest entry. An ack naming an unknown
  state is ignored.
- Then "last round-trip success" = send time of the oldest entry (the newest acknowledged state). The client's
  port hop (3.7) and its "last reply" notice (10.1) use this time.

### 6.5 Which state a diff starts from [choice, stock behavior]

- Normal choice: if the oldest unacknowledged state was sent less than RTO + 100 ms ago, the diff starts from the
  newest sent state (assume it arrived); otherwise from the newest acknowledged state (assume everything since
  was lost).
- Refinement: when the normal choice is not the acknowledged state, the sender also computes the diff from the
  acknowledged state and uses that one instead if it is not longer, or if it is shorter than 1000 bytes and at
  most 99 bytes longer. This makes most diffs robust to loss at small cost (seen in section 16: the second copy of
  typed text).
- Any base is correct as long as it is a state the receiver can still have (between floor and newest sent); the
  rules above only trade bandwidth against loss recovery.

### 6.6 When to send [choice, stock timers]

| constant            | client                             | server   | meaning                                                 |
| ------------------- | ---------------------------------- | -------- | ------------------------------------------------------- |
| send interval       | ceil(SRTT / 2), clamped 20..250 ms | same     | minimum gap between data sends ("frame rate")           |
| collection delay    | 1 ms                               | 8 ms     | wait after the first state change before sending it     |
| ack delay           | 100 ms                             | 100 ms   | latest ack after receiving new non-empty data           |
| heartbeat           | 3000 ms                            | 3000 ms  | latest send after the previous one                      |
| active retry window | 10000 ms                           | 10000 ms | resend data only while the peer was heard this recently |
| shutdown tries      | 16 sends or 10000 ms               | same     | give up waiting for the shutdown ack                    |

- Data timer. Stock evaluates it every time the sender wakes up. "Last send" is the time of the most recent send of
  any kind, which is also the send time of the newest sent state. A is the state assumed received (6.5),
  evaluated at the same moment. First matching case:
  1. local state differs from the newest sent state: send at max(time of first unsent change + collection delay,
     last send + send interval). The first unsent change is the moment the sender first finds its local state
     different from the newest sent state: a write that leaves the state as it was (for example showing a cursor
     that is already visible) does not start the delay; every send clears it (verified on stock 1.4.0). What counts
     as a change: see below;
  2. local state differs from A and a new peer state arrived within the active retry window: send at
     last send + send interval (and not before first change + collection delay, if the local state changed since
     the last send);
  3. local state differs from the acknowledged state and the peer was heard within the window: send at
     last send + RTO + 100 ms;
  4. otherwise no data send is pending.
- A changes with time: it is the newest sent state until F = (send time of the oldest unacknowledged state) +
  RTO + 100 ms, and the acknowledged state from F on. At F, case 3 turns into case 2. Under mosh's clamps the send
  interval is always shorter than RTO + 100 ms, and F is never later than case 3's deadline, so case 3 never fires
  before the switch.
- Exact rule for an implementation that computes deadlines in advance (local state equal to the newest sent state,
  different from the acknowledged state, peer heard within the window): next resend at
  max(F, last send + send interval).
  - One unacknowledged state: F = last send + RTO + 100, so resends come every RTO + 100 ms; each resend refreshes
    that state's send time, which moves F.
  - Several unacknowledged states: only the newest is ever resent, so the oldest one's send time stays fixed. Once
    F has passed, A stays the acknowledged state and resends (each a diff from the acknowledged state) go out every
    send interval, until an ack arrives or the peer has been silent for 10 s.
- Stock never schedules a wake-up at F itself. If nothing else wakes it first, its first resend comes at
  last send + RTO + 100 ms (later than F when several states are unacknowledged); after that it follows the two
  cases above. Both interoperate; the exact rule is never later than stock.
- Ack timer: starts at "now" (so each side sends at once on start); after every send it is last send + 3000 ms
  (the heartbeat); when a new in-order peer state with a non-empty diff arrives, it is pulled in to at most
  now + 100 ms (delayed ack). While shutting down, or after the peer announced shutdown: last send + send interval.
- When either timer fires: compute the diff; if empty, send an empty message (new number) only if the ack timer
  fired; if non-empty, send it. Every send re-arms the ack timer at now + 3000 ms.
- What counts as a change: stock compares terminal states coarsely. Rows compare by identity, so any write into a
  row is a change even when its cells end up the same (for example erasing cells that were already blank; verified
  on stock 1.4.0); cursor, pen, modes and the other fields compare by value. A write that touches no row and changes
  no value (showing a cursor that is already visible) is not a change. A new implementation may use any equality
  that never misses a real change **[choice]**.
- A changed state whose diff, after the base choice of 6.5, is empty: stock sends it only when the ack timer fires
  (as an empty message with a new number), unless an ack moves the acknowledged state first and the diff becomes
  non-empty; until then it re-checks at every collection delay. This happens when the screen returns to the
  acknowledged state while a newer state is unacknowledged (13; verified: the client shows the newer state about
  100 ms longer), or after a write that changed no visible cell. Sending such a state at once as an empty message
  with a new number is equally correct and shows the screen sooner **[choice]**.
- Effects worth knowing:
  - typed keys go out within about one send interval; screen updates at most once per send interval (20 ms on a
    fast link, 250 ms on a slow one): intermediate screens are skipped;
  - after 10 s without hearing the peer, data resends slow to the 3 s heartbeat;
  - at start, SRTT is 1000 so the interval is 250 ms until the first RTT sample.
- The server sends nothing before it knows the client's address (3.7) and pauses while detached.

### 6.7 Building a sync message [wire]

- version 2; base per 6.5; target per 6.2; ack = newest peer state received (6.8 step 8); floor = oldest entry
  of the sent list (the newest acknowledged state); diff; padding.

### 6.8 Receiving a sync message [peer]

- In order:
  1. process its ack (6.4);
  2. if a state with number = target is already held: ignore the rest (duplicate);
  3. if no state with number = base is held: ignore (cannot apply; a later message will start from a state the
     receiver has);
  4. drop held states numbered below floor;
  5. queue limit **[choice]**: if more than 1024 states are held, accept one new state, then refuse new ones for
     15 s;
  6. new state = copy of the base state with the diff applied (an empty diff copies the base);
  7. store it in number order;
  8. if it is now the newest held state: ack = its number; record "peer heard" = now (used by 6.6); if its diff
     was non-empty, pull the ack timer in (6.6). If a newer state is already held, stop after step 7: the state
     is kept as a possible base, but nothing else changes.
- The application always shows or uses the newest held state.
- Receivers must keep every state from floor to newest **[peer]**: the sender may start a diff from any of them.

### 6.9 Loss, reordering, duplication

- Loss: the sender keeps resending diffs (6.6) until acknowledged; the receiver converges on the newest state.
- Reordering: an older state arriving after a newer one is stored but never shown (6.8 step 8).
- Duplication or replay: rejected by step 2, or applied to a base it fits; it can never move the receiver back.
- Fragment loss: the whole message is lost; same as loss.

### 6.10 Roaming and resize at this layer

- Roaming happens below (3.7); the sync layer neither knows nor cares.
- Window size changes are ordinary state changes (section 7).

### 6.11 Shutdown [peer]

- The side that wants to end (user quit, shell exit, signal) starts shutdown: its local state is frozen and every
  message it sends from then on has target = 2^64-1 (base and diff as usual).
- The receiving side accepts state 2^64-1 like any other (6.8), so its ack becomes 2^64-1; it sends ack messages
  at the send interval; after it has sent one with ack = 2^64-1, it exits.
- The initiating side exits when the peer's ack is 2^64-1, or after 16 shutdown sends, or after 10 s.
  - Stock decides only when it wakes up: each wake-up takes in at most one datagram, then checks for the ack, then
    the limits, then sends what is due. Every received datagram is a wake-up of its own (also one that completes no
    message), and so is any other event (a timer, input, a signal).
  - So after the 16th shutdown message the next wake-up decides: if the datagram causing it is the ack, the
    shutdown is clean; if anything else wakes it first (another datagram, the time the 17th message would be due
    one send interval later, user input), it gives up. Verified on the stock client: the ack alone, 1 to 2 ms after
    the 16th message, gives a clean exit; two ordinary datagrams arriving first give the unclean warning.
  - The 10 s limit is checked the same way, at the first wake-up 10 s or more after shutdown started.
- Which events start the exchange, cut it short or end a session without it, per role: 6.13.

### 6.12 Errors

- Authentication failures, wrong direction, wrong version, oversized or malformed input: the message is dropped
  and the session continues **[peer]**. Stock reactions differ by kind:
  - cryptographic or malformed input (tag failure, wrong direction, bad compression): the client shows the error on
    its status line for about a second; the server logs it;
  - network-level errors (wrong version, oversized datagram, socket errors): the client shows the error and pauses
    200 ms; the server logs it and, once ten such errors have happened since it started, sleeps 100 ms on each
    further one.

### 6.13 How a stock session ends (both roles) [peer]

- What ends the application side of a stock server:
  - the server never watches the application process itself. It notices the end only through the pty: a read that
    returns end of file or fails (on Linux, once every process holding the terminal has closed it and the buffered
    output has been read), a failed write of input to it, or a failed window-size change;
  - when the command exits, the system hangs up its terminal for the terminal's foreground process group (the
    command's own group). Background processes in that group that die of the hangup close their handles, and the
    session ends right away. Processes that ignore the hangup, or run in another process group or session (as
    background jobs of an interactive shell do), keep the pty open: the session lasts until they exit or close it;
  - verified on stock 1.4.0 with a command that starts a background `sleep 8` and exits after 1 s: the shutdown
    exchange began at 1.0 s when the background process was in the command's group, at 8.0 s when it ignored the
    hangup or ran in its own session;
  - output written before the end is read first, so the last screen is complete.
- Stock server:

| event                                                                    | server attached                                                             | server detached (3.7)                                                                                                                                                                                                                 | no client heard yet                                                                                                |
| ------------------------------------------------------------------------ | --------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| application side ends (above)                                            | shutdown exchange (6.11)                                                    | shutdown starts but nothing is sent; if the client is heard within 10 s the server re-attaches and runs the exchange (the client exits cleanly); otherwise it ends 10 to 15 s later (it wakes at least every 5 s while shutting down) | the application is held until the first client state (2.7), so only a pty failure can cause this; then as detached |
| stop request: `SIGTERM`, `SIGINT`, `SIGUSR1` (2.3), network idle timeout | shutdown exchange; a further stop request during it ends the server at once | ends at once, no exchange                                                                                                                                                                                                             | ends at once, nothing sent                                                                                         |
| the client announces shutdown                                            | acknowledges, ends after sending the ack                                    |                                                                                                                                                                                                                                       |                                                                                                                    |
| its own shutdown is not acknowledged (6.11 limits)                       | ends                                                                        | ends                                                                                                                                                                                                                                  | ends                                                                                                               |
| no client within 60 s of start                                           |                                                                             |                                                                                                                                                                                                                                       | ends                                                                                                               |
| fatal error (block limit, 3.3)                                           | ends at once                                                                | ends at once                                                                                                                                                                                                                          |                                                                                                                    |

- Notes on the server table:
  - the network idle timeout (`MOSH_SERVER_NETWORK_TMOUT`) keeps requesting a stop at every wake-up, so once it
    fires the server ends at its next wake-up, after at most one shutdown message (read from the code, not run);
    measured on stock 1.4.0 (black box, 12 runs):
    with 2 s and 5 s set, exit status 0 a median 2.004 s and 5.003 s after the last client datagram, no shutdown
    message sent; unset, or with the client still talking, alive through 12 s;
  - verified on stock 1.4.0: a stop with no client heard: gone after 13 ms, nothing sent; a second stop 5 ms after
    the first: one shutdown message, gone after 18 ms (one stop alone: 16 messages over about 300 ms); detached
    since 42 s, application ended at 47 s, client through again at 50 s: a shutdown message right after the
    client's first datagram, clean client exit; the same without the client: alive at 55 s, gone by 58 s; a stop at
    47 s instead: nothing sent, gone at once, the client left showing its last-contact notice.
- Stock client:

| event                                                                                                        | effect                                                                                                                         |
| ------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------ |
| user quits (escape key then `.`), end of or error on its own input, `SIGTERM`, `SIGINT`, `SIGHUP`, `SIGPIPE` | shutdown exchange (6.11); during it further stops, quit keys and input are ignored, so all 16 messages still go out (verified) |
| the server announces shutdown                                                                                | acknowledges, ends cleanly                                                                                                     |
| no server state within 15 s of start                                                                         | time-out notice, shutdown exchange, then ends with a message that the connection failed                                        |
| the server falls silent after contact                                                                        | never ends on its own; the status bar counts up (10.1)                                                                         |
| fatal error (block limit, 3.3), or its own window size cannot be read                                        | ends at once, without the exchange                                                                                             |

- The stock client reports a clean exit when its shutdown was acknowledged or it acknowledged the server's;
  otherwise it warns that the server may still be running (10.3).

## 7. Mosh's two state types

### 7.1 Client to server: the input stream

- The state is the ordered list of input events since the session started. An event is either one key byte or a
  resize (columns, rows). State 0 is the empty list. Each later state extends the earlier ones (append only).
- Diff from state A to state B: the events of B after the first len(A) events. **[wire]**
- A sender need not keep the whole history: both sides may forget the prefix both have acknowledged; only the
  events after the base matter **[choice]**.
- Diff encoding **[wire]**: a protobuf message whose field 1 (bytes, repeated) holds the items, in event order.
  Each item is itself a message with exactly one of these fields:

| item field | type    | content | sub-fields                                    |
| ---------- | ------- | ------- | --------------------------------------------- |
| 2          | message | keys    | field 4, bytes: one or more key bytes         |
| 3          | message | resize  | field 5, int32: columns; field 6, int32: rows |

- Stock senders put consecutive key bytes into one keys item **[choice]**; a resize is always its own item.
- Receivers apply items in order; an item with neither field is ignored; if an item holds both, stock servers use
  only the keys **[peer]** (so never combine them).
- Example item for "resize to 20x5": `0a 06 1a 04 28 14 30 05` (field 1 length 6, holding field 3 length 4, holding
  field 5 = 20 and field 6 = 5).

### 7.2 How the stock server uses input

- After each received message that makes a newer client state the newest, the server takes the events between
  the previous newest and the new newest state, in order:
  - key bytes go through the input translator (9.2) and are written to the shell's pty;
  - resizes: in a run of consecutive resize events only the last one is applied (pty size and the server's screen
    model); 1.3.x applied the first one of the run **[peer]**, see 14;
  - if there were any events, the new client state number is registered for the echo acknowledgment (7.5). Key
    bytes and resizes both count: a state that only holds a resize is registered (verified: section 16, echo acks
    1 and 8); a state with no events (an ack or heartbeat) is not.
- All key bytes of one new client state reach the pty together: an application reading its terminal gets them in
  one read, as typed together. Loss makes such states on its own: a re-sent client state also holds every key typed
  after the lost one. An application that guesses pastes from timing (Codex) then takes an Enter in that state as
  pasted text, a newline instead of a submit; stock and Dispatch's server alike (case P2). Writing the bytes apart
  is a server choice the wire doesn't show **[choice]**; it would also split pastes not marked as pastes.
- Resize sizes must be at least 1x1: a stock server aborts on zero or negative sizes **[peer]**. Very large sizes
  cost the server memory (width x height cells); keep them sane **[choice]**.
- The first new client state releases the shell (2.7). The stock client's first state holds exactly one event: a
  resize with its terminal size.

### 7.3 Server to client: the terminal state

- The state is the server's screen model (section 8) plus one number, the echo acknowledgment (7.5).
- Diff encoding **[wire]**: a protobuf message whose field 1 (bytes, repeated) holds the items; each item has
  exactly one of:

| item field | type    | content    | sub-fields                                                                   |
| ---------- | ------- | ---------- | ---------------------------------------------------------------------------- |
| 2          | message | host bytes | field 4, bytes: terminal output to feed to the client's emulator (section 8) |
| 3          | message | resize     | field 5, int32: columns; field 6, int32: rows                                |
| 7          | message | echo ack   | field 8, uint64: client state number (7.5)                                   |

- What a stock server puts in a diff from base state B to new state N, in this order:
  1. echo ack, if N's echo number differs from B's;
  2. resize, if N's screen size differs from B's;
  3. host bytes, if the screens differ and the generated output is not empty.
     An empty diff means no change.
- How a stock client applies the items, in order **[peer]**:
  - host bytes: fed through its terminal emulator (section 8.7);
  - resize: its screen model takes the new size (rows added or removed at the bottom, columns at the right; new
    cells blank; scroll region reset; cursor clamped; row wrap flags cleared when the width changes);
  - echo ack: stored; it must never decrease relative to the base state, a stock client aborts if it does.
  - If an item holds more than one field, stock clients use the first of: host bytes, resize, echo ack.
- Host bytes must not make the client's emulator answer (device attribute or status queries): stock clients abort
  on any reply **[peer]**. Stock servers never send such queries; the server's own emulator answers the
  application's queries itself.

### 7.4 The agreed state 0 [peer]

- Client state 0: an empty input list. Terminal state 0 is NOT sent; each side builds it:
  - the stock client: a blank screen of the client's own terminal size at start, echo number 0;
  - the stock server: a blank screen of its initial size (2.7: the ssh pty size, or 80x24), echo number 0.
- The server emits a resize item and a full redraw only when its base and new states differ in size. If the
  client's state 0 has another size than the server's while the server's own states keep one size, early diffs
  from base 0 are generated for the server's size and the client's copy is wrong until the next size change.
- Stock avoids this because the ssh pty has the client's size, and because the client's first event is a resize
  (any size change makes the next diff start with a resize and a full redraw).
- Rule for a new client: give its state 0 the size the server will start with (the remote pty size it asked ssh
  for, or 80x24 without a pty), and send its real size as its first event. A size mismatch then heals with the
  first resize; a matching size needs nothing.
- Rule for a new server serving stock clients: it cannot know the client's state-0 size for sure, so make every
  diff whose base is state 0 start with a resize item and a full redraw (8.3 part 5), even if the sizes look equal.
  Apply the client's first resize before generating the first diff.

### 7.5 Echo acknowledgment [peer]

- Purpose: tells the client which of its input has been processed long enough that its echo, if any, should now be
  on the screen. The stock client uses it to confirm or discard locally predicted characters (section 12).
- Stock server rule: for every newest client state that carried events, remember (state number, arrival time).
  The echo number is the largest remembered number whose arrival time is at least 50 ms in the past; older
  entries are dropped. When it changes, the server's terminal state changes, so a diff carrying it goes out.
- The echo number never decreases. 0 means "nothing yet".
- First echo ack of a session **[choice]**: stock schedules a wake-up for an echo ack only once an earlier input
  state has been acknowledged, so the session's very first input state (the client's initial resize) gets its echo
  ack at the server's next wake-up for any other reason: in section 16, the client's delayed ack about 100 ms
  later; at worst the client's 3 s heartbeat. Sending it 50 ms after the state, like later ones, is fine.
- On a link with loss and jitter, how many typed keys a stock client shows at once varies a lot from run to run,
  with a stock server too (0 to 8 of 10 per run, about 4 on average, case P1). Compare a server with stock by when
  it sends echo numbers (there: median about 75 ms after the input state arrived, never under 50 ms), not by that
  count.
- A stock client checks a prediction only once the echo number has reached the client state that carried the
  keystroke. A server that never sends echo acks leaves every prediction unchecked: predicted characters the
  client already shows are neither confirmed nor taken back. A server for stock clients must send echo acks.

## 8. Host output

- The server runs the application's output through its own terminal emulator and keeps the result as a screen
  model. To move the client from base state B to new state N it emits host bytes: escape sequences that, fed to
  an emulator holding B, produce N. The client never sees the application's raw output.
- So the client needs an emulator that agrees with the server's model for the sequences the server emits (8.4,
  8.5), not a full terminal. The server role needs the reverse: knowing what the stock client's emulator does with
  any bytes (8.7).

### 8.1 What a terminal state contains

- Size: columns and rows, each at least 1.
- Cells, one per column and row. A cell holds:
  - contents: empty, or one character followed by zero-width characters attached to it (at most 32 bytes of
    UTF-8; further zero-width characters are dropped **[choice]**);
  - a wide flag (the character takes this column and the next; the next cell is blank and never drawn on its own);
  - a "starts with a zero-width character" flag (drawn after a no-break space, U+00A0);
  - renditions: bold, italic, underline, blink, inverse, invisible; foreground and background color, each one of:
    default, 8 basic colors, 256 indexed colors, 24-bit RGB (24-bit from 1.4.0);
  - in later unreleased source, a hyperlink (parameters and URL).
- A per-row "wrapped" flag: the line continues on the next row (set when printing wrapped past the row end).
- Cursor: row, column, visible or hidden.
- The pen: renditions the next printed character gets. **The pen is part of the synchronized state.**
- Modes that travel: reverse video (DEC mode 5), bracketed paste (2004), mouse reporting (none, 9, 1000, 1001,
  1002, 1003), focus events (1004), mouse encoding (default, 1005, 1006, 1015).
- Window title, icon name (both sets of characters), a "title was ever set" flag, clipboard text (1.4.0+), and a
  bell counter.
- Kept by the server but never sent (the client cannot know them, and the server's output never depends on them)
  **[choice]**: scroll region, origin mode, autowrap mode, insert mode, tab stops, saved cursor, application cursor
  keys (the server applies it to input itself, 9.2), mouse alternate scroll (1007), the pending-wrap condition.
- Not modeled at all **[choice]**: scrollback, alternate screen, character sets, faint, strikethrough and other
  attributes, cursor shape, keypad mode, color palette changes (full list in 8.7).

### 8.2 The client terminal the server assumes at state 0 [peer]

- Blank screen of the agreed size (7.4): every cell empty with default renditions; no row wrapped.
- Cursor at row 1, column 1 (top left), visible. Pen: default (no attributes, default colors).
- Scroll region: whole screen. Autowrap on. Origin mode off. Insert mode off.
- Reverse video off; bracketed paste off; mouse reporting off; focus events off; mouse encoding default.
- No title, empty clipboard, bell counter 0. The terminal parser is idle (not inside an escape sequence).
- The client must also keep, for every later state, the complete emulator state (screen, cursor, pen, modes,
  title, bell counter) **[peer]**: the next diff may start from any held state and assumes exactly that state.

### 8.3 How the server builds host bytes (stock behavior)

- Given base B (what the client has) and new N. The parts below appear in this order; each only when needed.
  1. Bell: one BEL if N's bell counter differs from B's (several bells in between become one).
  2. Title: if a title was ever set in N and (icon name or title differ from B): one OSC 0 with the title when icon
     name and title are equal, else OSC 1 with the icon name then OSC 2 with the title.
  3. Clipboard: OSC 52 if N's clipboard text differs from B's.
  4. Reverse video: DEC mode 5 set or reset, if it differs.
  5. Full redraw, only if N's size differs from B's: reset scroll region, reset pen, home, erase screen; from here
     on the server treats the client screen as blank, the cursor at top left, and the pen as default.
  6. Hide the cursor, in a full redraw (always), or before the first cursor move while the cursor is visible.
  7. Scroll shortcut (not in a full redraw): if N's row 1 is the same line (one the application scrolled, not
     merely equal text) as B's row k+1 for some k >= 1, and the following rows match too, the top part of the
     screen scrolled up by k lines. The server resets the pen to default, then:
     - if the scrolled block reaches the bottom row and the cursor is on the bottom row: CR and k LFs;
     - else: set the scroll region to rows 1..(block bottom), move the cursor to the block's bottom row column 1,
       send k LFs, reset the scroll region (the cursor position is unknown afterwards).
       Rows that came into view are then drawn as changed rows. Scrolls that do not start at row 1 are not detected:
       those rows are simply redrawn **[choice]**.
  8. Rows, top to bottom, each compared cell by cell with the client's row (after any scroll shortcut):
     - unchanged cells are skipped (in a full redraw nothing is skipped);
     - a run of empty cells with the same renditions: move to its start and set the pen to those renditions;
       - a run reaching the row's end: erase to end of line, or write spaces if the row is wrapped;
       - a run ending inside the row: erase that many characters if the run is longer than 4 cells (the cursor
         stays at the run start), else write spaces; the cell after the run is then redrawn even if unchanged;
     - a changed non-empty cell: move to it, set the pen to its renditions if different, write its contents (a
       no-break space first if it starts with a zero-width character). A wide cell advances two columns;
     - before writing the last cell of a wrapped row, the server forgets the cursor position, so it moves there
       with an explicit cursor position;
     - after writing into the last column of a row that is not the bottom row: if the row is wrapped, continue
       straight into the next row (the client's autowrap carries the cursor); else CR LF.
  9. Cursor: move to N's cursor position, if not already there (always in a full redraw).
  10. Cursor visibility: show or hide to match N (always in a full redraw).
  11. Pen: set to N's pen if different from the pen in effect (always in a full redraw).
  12. In later unreleased source: hyperlink state, like the pen.
  13. Bracketed paste, mouse reporting, focus events, mouse encoding: each when different (always, in a full
      redraw).
- Cursor moves: when the server knows where the cursor is, a move to column 1 at most 4 rows down is CR (only if
  not already in column 1) plus line feeds; a move 1 to 4 columns left on the same row is that many backspaces;
  anything else is an explicit cursor position.
- Positions tracked by the server count a just-printed last column as "one past the row end" (see trap 8.6.1).

### 8.4 Byte forms the server emits [wire]

- ESC is 0x1B; CSI is the two bytes ESC `[`; OSC is ESC `]`; BEL is 0x07; numbers are decimal ASCII.

| bytes                                                 | used for                                                  | notes                                                       |
| ----------------------------------------------------- | --------------------------------------------------------- | ----------------------------------------------------------- |
| `BEL`                                                 | bell (8.3 part 1)                                         |                                                             |
| `OSC 0 ; text BEL`                                    | title = icon name                                         | text is UTF-8, no control characters                        |
| `OSC 1 ; text BEL` `OSC 2 ; text BEL`                 | icon name, then title, when they differ                   |                                                             |
| `OSC 52 ; c ; data BEL`                               | clipboard (1.4.0+)                                        | data exactly as the application sent it (normally base64)   |
| `CSI ? 5 h` / `CSI ? 5 l`                             | reverse video on / off                                    |                                                             |
| `CSI r`                                               | reset scroll region (no parameters)                       | start of a full redraw; end of a region scroll              |
| `CSI 0 m`                                             | pen reset                                                 | start of a full redraw                                      |
| `CSI H`                                               | cursor home                                               | start of a full redraw                                      |
| `CSI 2 J`                                             | erase whole screen                                        | start of a full redraw, after `CSI 0 m`                     |
| `CSI ? 25 l` / `CSI ? 25 h`                           | hide / show cursor                                        |                                                             |
| `CSI 1 ; B r`                                         | scroll region rows 1..B                                   | only in the scroll shortcut                                 |
| `CSI R ; C H`                                         | cursor to row R, column C (1-based)                       |                                                             |
| `CR`, `LF`, `BS`                                      | short cursor moves; LF also scrolls (shortcut)            | at most 4 BS in a row; LF counts up to 4 for moves          |
| `CSI K`                                               | erase from cursor to end of line                          | no parameter                                                |
| `CSI N X`                                             | erase N characters from the cursor, N >= 5                | cursor does not move                                        |
| `CSI 0 ; ... m`                                       | set the pen                                               | always starts with `0`; see below                           |
| UTF-8 text                                            | cell contents                                             | one character plus its zero-width characters per cell       |
| `U+00A0` + zero-width                                 | a cell that starts with a zero-width character            |                                                             |
| spaces                                                | empty runs of 1..4 cells; empty runs ending a wrapped row |                                                             |
| `CSI ? 2004 h` / `l`                                  | bracketed paste on / off                                  |                                                             |
| `CSI ? 1003 l CSI ? 1002 l CSI ? 1001 l CSI ? 1000 l` | mouse reporting off                                       | exactly this sequence                                       |
| `CSI ? M l` then `CSI ? N h`                          | mouse reporting changed from M to N                       | the `l` only if M was not "off"; M, N in 9, 1000..1003      |
| `CSI ? 1004 h` / `l`                                  | focus events on / off                                     |                                                             |
| `CSI ? 1015 l CSI ? 1006 l CSI ? 1005 l`              | mouse encoding back to default                            | exactly this sequence                                       |
| `CSI ? M l` then `CSI ? N h`                          | mouse encoding changed                                    | the `l` only if M was not default; M, N in 1005, 1006, 1015 |
| `OSC 8 ; params ; url ESC \`                          | hyperlink start (later unreleased source only)            | `OSC 8 ; ; ESC \` ends a link                               |

- Pen sequence (1.4.0): `CSI 0`, then `;1` bold, `;3` italic, `;4` underline, `;5` blink, `;7` inverse, `;8`
  invisible (in this order, each only if set), then the foreground, then the background, then `m`:
  - basic color c (0..7): `;3c` foreground, `;4c` background;
  - indexed color i (8..255): `;38;5;i` / `;48;5;i`. Indexed colors 0..7 are sent in the basic form, and the bright
    forms 90..97 / 100..107 are sent as indexes 8..15 (verified on stock 1.4.0: `CSI 91 m` comes out as
    `CSI 0;38;5;9 m`);
  - RGB: `;38;2;r;g;b` / `;48;2;r;g;b`;
  - default: nothing.
- 1.3.x pen sequence: `CSI 0 [;attrs] [;3c] [;4c] m`, followed by a separate `CSI 38;5;i m` and/or `CSI 48;5;i m`
  for indexed colors 8..255; no RGB (14).
- Nothing else ever appears in host bytes from a stock server: no tabs, no insert or delete, no scrolling commands
  other than LF, no character sets, no queries.

### 8.5 What the client's emulator must do with those bytes [peer]

- Printing a character of width w (w per 8.6.2) at the cursor:
  - if pending wrap is set (and autowrap on, which it always is): mark the current row wrapped, move to column 1 of
    the next row (scrolling the screen up one line if on the bottom row), then print;
  - the cell gets the character and the pen; a wide character also blanks the cell to its right;
  - the cursor advances by w; if that passes the last column, the cursor stays on the last column with pending
    wrap set;
  - a wide character printed while the cursor is on the last column and pending wrap is not set: see 8.6.4.
- Zero-width characters attach to the cell most recently printed into (the server always sends them right after
  the character they belong to).
- CR: column 1, clears pending wrap. LF: down one row; on the bottom row of the scroll region, the region scrolls
  up one line (the new line is blank: empty cells with the pen's background color); the column is kept; clears
  pending wrap. BS: one column left (not past column 1); clears pending wrap (see 8.6.1).
- `CSI R;C H`, `CSI H`: absolute move (clamped to the screen); clear pending wrap.
- `CSI K`, `CSI N X`, `CSI 2 J`: the erased cells become empty with no attributes and the pen's background color
  (background color erase); the cursor does not move; pending wrap cleared.
- `CSI 1;B r` and `CSI r`: set or reset the scroll region and move the cursor to top left; pending wrap cleared.
- `CSI 0;...m`: replace the pen completely (`0` resets everything first; then each listed attribute and color).
  Pen changes do not clear pending wrap.
- `CSI ? N h/l`: record the mode; does not clear pending wrap.
- OSC 0/1/2: set title and/or icon name; OSC 52 `c`: set the clipboard to the data; BEL: bell.
- The client shows (or forwards) title, clipboard, bell and the modes as it sees fit; the mouse, focus and
  bracketed paste modes decide how it encodes the user's input (9.1).

### 8.6 Traps (client role)

- Two parts of stock mosh meet in host bytes: its terminal emulator (the server feeds program output into it, the
  stock client feeds host bytes into it) and the server's frame generator (8.3), which writes host bytes assuming
  how the client's emulator reacts. For ordinary output they agree. Traps 1 and 4 are the two places where the
  generator (or the screen model behind it) assumes something mosh's own emulator does not do. Feeding the same
  sequences to stock mosh as program output therefore shows ordinary terminal behavior; the mismatch only shows in
  host bytes, where both sequences do occur (verified).

1. **Backspace after the last column (mosh bug: the generator and the emulator disagree).**
   - Emulator rule. Mosh's emulator (the server runs program output through it; the stock client runs host bytes
     through it) leaves the cursor on the last column with pending wrap after a character is printed there; a BS
     then moves to the column before it and clears pending wrap, as in xterm without reverse wrap and in Ghostty.
     Program output is handled like any terminal handles it.
   - Generator assumption. The server's frame generator (8.3) counts the client's cursor after a printed cell as
     the cell's start column plus its width, even when that is past the last column, and computes relative moves
     from there. This reaches the host bytes in one situation: a frame writes the last column of the bottom row and
     the cursor's target is 1 to 4 columns to the left on that row; the generator then sends that many BS, counted
     from one column past the edge. Verified on stock 1.4.0: the application fills the bottom row of a 20-column
     screen and leaves its cursor in column 20; the host bytes end with the 20 characters and one BS, meant to
     leave the cursor in column 20.
   - What the stock client shows: column 19, one left of the server's cursor (its own redraw of the user's terminal
     adds the same error once more, so the user sees column 18). The error lasts until a move that sets the column
     absolutely (CR, cursor position). If a later frame reaches a cell on that row with backspaces first, that cell
     is drawn one column off as well.
   - What a client of a stock server must do to show the server's screen, for host bytes only: keep the column
     after a printed cell unclamped (start column + width), let each BS step that column back by one, and show the
     cursor at the smaller of that column and the last column. In the common case this reads: in pending wrap, the
     first BS only clears it. All other input follows 8.5. This is not how a terminal should treat program output;
     an emulator that also handles program output needs it as a mode used only for mosh host bytes.
2. **Character width.** The server decides widths and the client must agree exactly, or every later cell on the
   row shifts:
   - U+0020..U+007E and U+00A0..U+00FF: width 1 (including U+00AD soft hyphen);
   - everything else: the C library `wcwidth` of the server's system, in its UTF-8 locale: 2 wide, 1 narrow,
     0 attaches to the previous cell, -1 (control or unassigned in that library's tables) is dropped and never
     reaches the client;
   - so a server with an older C library drops emoji it does not know, and widths of recent characters vary by
     server **[choice, limitation]**. A client cannot learn the server's table; use a current Unicode East Asian
     Width table, and expect rare mismatches.
3. **No grapheme clusters.** Width is per character: zero-width joiners, variation selectors and combining marks
   attach to the previous cell; the next character after a joiner starts a new cell with its own width. A client
   emulator that merges a joined emoji sequence into one cell (grapheme clustering) shifts the rest of the row.
   Turn clustering off.
4. **Wide character in the last column after narrowing (mosh bug: the screen model and the emulator disagree).**
   - Emulator rule. Mosh's emulator (program output on the server, host bytes on the stock client): a wide
     character arriving while the cursor is on the last column, without pending wrap and with autowrap on, blanks
     the last cell and is printed at the start of the next row, scrolling if needed, as in xterm and Ghostty. So
     printing never leaves a wide character in the last column.
   - Screen model on narrowing (server). Rows are cut at the new width; a wide character that started in the new
     last column stays there, still wide, half visible. Only narrowing creates this state.
   - Generator. The full redraw after the size change prints that cell where the model has it: a cursor move to the
     last column, the wide character, then CR LF (on the bottom row, a final cursor move with the cursor counted at
     the last column + 2, see trap 1). Verified on stock 1.4.0: narrowing 20 to 19 columns with a wide character in
     columns 19 and 20 produced `CSI 2;19 H`, the wide character, CR LF.
   - What the stock client shows: its emulator wraps the character to the next row, the following CR LF lands one
     row too low, and near the bottom the whole screen scrolls (verified). It stays wrong until the affected rows
     change again: the server only redraws rows that changed in its own model.
   - What a client of a stock server must do to show the server's screen, for host bytes only: store a wide
     character arriving on the last column without pending wrap in the last column (shown clipped to one cell), set
     pending wrap, and count its column as the last column + 2 for trap 1's rule. Program output must not be
     treated this way.
5. **The pen persists.** Frames assume the pen of the base state: a cell whose renditions equal the pen is written
   without any SGR. Resetting attributes between frames, or between host-bytes items, breaks colors.
6. **Diffs apply to the base state, not to the screen on display.** Keep a full emulator copy per held state
   number (copy on write makes this cheap); apply each diff to a copy of its base.
7. **Cursor and visibility persist too.** Moves are relative to the base state's cursor (CR, LF, BS); visibility
   toggles assume the base state's visibility.
8. **First host output of a 1.4.0 session** starts with a lone LF (the shell release, 2.7).
9. **Resize items come before host bytes**, and host bytes after a size change always start with a full redraw;
   the client's own resize behavior is therefore irrelevant except for the cursor clamp before the redraw.
10. **Icon-only title changes are late.** A change of only the icon name is not a state change; it travels with
    the next other change. Title text is limited by the server to 256 characters minus the 2-character prefix
    (8.7).
11. **Clipboard repeats are lost.** Copying the same text twice changes nothing, so the second copy is not sent.
12. **1.3.x pen format** (two SGR sequences for indexed colors, 8.4).
13. **Hyperlinks (later source only)** end with `ESC \`; in the stock client's emulator that ESC also ends pending
    wrap, so a hyperlink change exactly at a wrapped row's end misplaces the next character there. Released 1.4.0
    does not send hyperlinks.

### 8.7 Server role: what the stock client's emulator does with host bytes

- The stock client feeds host bytes to the same emulator the stock server uses for application output. Anything
  outside this list is ignored (and, if it is a control function, clears pending wrap). Stock 1.4.0 behavior.
- Decoding **[peer]**:
  - input is UTF-8, decoded byte by byte; invalid sequences become U+FFFD (maximal valid prefix replaced, the
    offending byte retried); surrogates and values above U+10FFFF become U+FFFD; a lone byte 0x80..0x9F is invalid
    UTF-8, so it prints U+FFFD rather than acting as a C1 control;
  - C1 controls only arrive as UTF-8 encoded U+0080..U+009F or as their ESC forms;
  - escape sequence parsing follows the common DEC-compatible state machine (as in ECMA-48 / VT500 parsers):
    CAN and SUB abort a sequence; ESC restarts; CSI parameters are digits and `;` only (a `:` makes the whole
    sequence ignored, so colon forms such as `CSI 4:3 m` or `CSI 38:2::r:g:b m` do nothing); private markers
    `< = > ?` only directly after CSI; at most 100 parameter characters are kept, a parameter above 65535 counts
    as missing, and a parameter of 0 counts as missing (so `CSI 0 A` moves one row).
- Printing: as in 8.5, with the width rules of 8.6.2 computed by the client's own C library. Also: insert mode
  shifts cells right before printing; with autowrap off, printing at the last column overwrites it.
- C0 controls: BEL (bell counter), BS, HT, LF, VT and FF (both like LF), CR. Others ignored.
- C1 controls (or ESC + letter): IND (ESC D, like LF), NEL (ESC E, CR + LF), HTS (ESC H, set tab stop), RI (ESC M,
  up one row, scrolling the region down at its top). DCS, SOS, PM, APC strings are swallowed until ST.
- ESC sequences: `ESC 7` saves cursor position, pen, autowrap and origin mode; `ESC 8` restores them (clamped);
  `ESC c` full reset (screen, cursor, pen, modes, tab stops, title and clipboard; the icon name, the "title was
  set" flag and the bell counter survive); `ESC # 8` fills the screen with `E`. All others (character sets, keypad
  modes, etc.) are ignored.
- CSI sequences (Pn default 1 unless noted):

| sequence                                 | effect in the stock emulator                                                                                                                                                                                                                                                                                                                                                                  |
| ---------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `CSI Pn A` / `B`                         | cursor up / down, clamped to the screen (to the region only in origin mode)                                                                                                                                                                                                                                                                                                                   |
| `CSI Pn C` / `D`                         | cursor right / left, clamped                                                                                                                                                                                                                                                                                                                                                                  |
| `CSI Pr;Pc H` / `f`                      | cursor position (relative to the region top in origin mode)                                                                                                                                                                                                                                                                                                                                   |
| `CSI Pn G` / `` ` ``                     | cursor to column; `CSI Pn d`: cursor to row                                                                                                                                                                                                                                                                                                                                                   |
| `CSI Pn I` / `Z`                         | forward / backward tab stops (keeps pending wrap)                                                                                                                                                                                                                                                                                                                                             |
| `CSI Ps J`                               | erase below (0, default), above (1), all (2); others ignored                                                                                                                                                                                                                                                                                                                                  |
| `CSI Ps K`                               | erase right (0), left (1), line (2)                                                                                                                                                                                                                                                                                                                                                           |
| `CSI Pn L` / `M`                         | insert / delete lines within the scroll region; then cursor to column 1                                                                                                                                                                                                                                                                                                                       |
| `CSI Pn @` / `P`                         | insert / delete characters                                                                                                                                                                                                                                                                                                                                                                    |
| `CSI Pn X`                               | erase characters                                                                                                                                                                                                                                                                                                                                                                              |
| `CSI Pn S` / `T`                         | scroll the region up / down                                                                                                                                                                                                                                                                                                                                                                   |
| `CSI Ps g`                               | clear tab stop here (0) or all (3)                                                                                                                                                                                                                                                                                                                                                            |
| `CSI Pt;Pb r`                            | scroll region; invalid (bottom <= top) ignored; cursor home                                                                                                                                                                                                                                                                                                                                   |
| `CSI ... m`                              | pen: 0 reset; 1 3 4 5 7 8 set; 22 23 24 25 27 28 clear (22 clears bold); 30..37, 39, 40..47, 49; 90..97 and 100..107 become indexes 8..15; `38;5;i`, `48;5;i`; `38;2;r;g;b`, `48;2;r;g;b` (1.4.0+). 2 (faint), 9, 21, 53 and all others ignored                                                                                                                                               |
| `CSI 4 h` / `l`                          | insert mode on / off (only mode 4)                                                                                                                                                                                                                                                                                                                                                            |
| `CSI ? Pm h` / `l`                       | 1 cursor keys (server-side input, 9.2); 3 clears the screen and homes (no width change), for both h and l; 5 reverse video; 6 origin mode (homes, for both h and l); 7 autowrap; 25 cursor visible; 9, 1000..1003 mouse reporting; 1004 focus; 1005, 1006, 1015 mouse encoding; 1007 alternate scroll; 2004 bracketed paste. Others (47, 1047, 1049 alternate screen; 12; 2026; etc.) ignored |
| `CSI ! p`                                | soft reset: insert off, origin off, cursor visible, cursor keys normal, full region, pen reset, saved cursor cleared                                                                                                                                                                                                                                                                          |
| `CSI c`, `CSI > c`, `CSI 5 n`, `CSI 6 n` | produce replies: **a stock client aborts** (7.3)                                                                                                                                                                                                                                                                                                                                              |

- OSC (terminated by BEL, by ST, or by any ESC; at most 16384 characters kept):
  - `0;text`, `;text` (same as 0), `1;text`, `2;text`: title and/or icon name; text cut to 256 characters
    including the prefix; only printable characters are kept;
  - `52;c;data`: clipboard (only the selection letter `c`; data stored as is);
  - nothing else is acted on: other commands (4, 7, 9, 10, 11, 104, 133, 777, ...) are ignored, and so is 8
    (hyperlinks) in 1.4.0; only single-digit command numbers are even parsed, besides `52;c;`.
- The stock client then draws its own screen model on the user's terminal with its own differencing, using that
  terminal's terminfo entry, and adds its notification bar and prediction overlays (section 12). Its window title
  is the synchronized title prefixed with `[mosh] ` (unless disabled), set only after a title was ever set.

### 8.8 Server role: generating host bytes for stock clients

- A diff must be correct against the exact base state the client holds, and stock clients apply it to that base.
  So the server needs a screen model of its own and must generate output per (base, new) pair. Passing the
  application's raw output through does not work: diffs may start from any acknowledged state, and the stock
  client's emulator lacks much of what applications use (alternate screen, character sets, ...).
- Any generator is correct if the stock client's emulator (8.7), starting from base B, ends exactly at N; how the
  bytes are chosen is the implementer's design. 8.3 is only one known-good generator, not a requirement. Whatever
  generator is used, avoid the two stock bugs **[choice]**:
  - after writing the last column of the bottom row, move with an explicit cursor position, never with BS (8.6.1);
  - never leave a wide character in the last column after narrowing: blank it in your model, so it is never
    printed there (8.6.4).
- Stay inside what 8.7 says the stock client handles; the sequences of 8.4 are known to work. Never send queries.
- The pen, cursor and visibility at the start of a frame are the base state's; track them per state.
- Version policy: 1.3.x clients misread RGB colors and ignore the clipboard; the protocol has no version exchange
  (every version says 2), so a server that must serve 1.3.x clients should map RGB to the nearest indexed color
  **[choice]**.
- Keep each decompressed diff under 4 MiB (4.3).

### 8.9 Server role: the stock client's own display and character widths

- The stock client draws the user's terminal (or tmux) from its own emulator state with the same frame method
  (8.3), assuming that terminal gives every character the width the client's C library gives it (8.6.2).
- Where the user's terminal disagrees, the rest of that row is shifted on screen, and later updates that change
  only part of the row leave stale characters there until a full repaint (Ctrl-L). It happens with a stock server
  too; neither side can repair it. Verified on stock 1.4.0:
  - in tmux 3.5a, with glibc 2.41 on the client: a lone regional indicator, and an emoji followed by U+FE0F, are 2
    columns in tmux but 1 in the client; a joined emoji sequence (U+1F469 U+200D U+1F4BB) and an emoji with a
    skin-tone modifier are 2 columns in tmux but 4 (two cells) in the client;
  - two regional indicators in adjacent cells stay aligned: tmux draws one 2-column flag over the 2 cells.
- So a server for stock clients must send the characters exactly as the application printed them, one cell per
  character with zero-width characters attached (8.6.2, 8.6.3), and must never create such characters itself: for
  example, dropping one half of a regional indicator pair leaves a lone one that shifts the row **[peer]**. The
  other mismatches come from the application's output and cannot be fixed from the server.
- A new client draws its own screen and can place every cell at its column; this is not a protocol matter
  **[choice]**.

## 9. Client input

### 9.1 Keys (client role)

- A key press is sent as the bytes a terminal would send for it, as key events of the input stream (7.1).
- The stock client forwards its local terminal's bytes unchanged, with that terminal switched to application cursor
  key mode and its keypad left numeric. A new client should send the same **[peer]**:
  - text as UTF-8; Enter as CR; Backspace as DEL (0x7F); Tab as HT; control keys as C0 bytes. (The stock client
    sends what its terminal driver delivers: keys typed before it switched its terminal to raw mode were already
    translated by the driver, so Enter can arrive as LF early in a session. Servers pass either through.)
  - arrows as `ESC O A`, `ESC O B`, `ESC O C`, `ESC O D` (the server converts them, 9.2); arrows with modifiers
    as `CSI 1 ; m A` etc. (passed through unchanged);
  - Home and End as `ESC O H` and `ESC O F`; F1..F4 as `ESC O P` .. `ESC O S`; other keys in the usual xterm
    forms (`CSI n ~`, ...);
  - keypad keys as their plain characters (keypad application mode is not supported, 8.7).
- Mouse, focus and paste follow the synchronized modes (8.1): mouse reports in the active reporting mode and
  encoding; `CSI I` / `CSI O` on focus change while mode 1004 is on; pasted text between `CSI 200 ~` and
  `CSI 201 ~` while mode 2004 is on.
- The stock client's escape key (12) is local and never reaches the server unless passed on deliberately.

### 9.2 What the stock server does with key bytes [peer]

- The bytes pass through a small translator, then go to the shell's pty (so the pty's line discipline applies:
  Ctrl-C interrupts, etc.):
  - it works byte by byte with three states, starting idle:

| state         | byte                                                                        | passed to the pty   | next state    |
| ------------- | --------------------------------------------------------------------------- | ------------------- | ------------- |
| idle          | ESC                                                                         | ESC                 | after ESC     |
| idle          | any other                                                                   | the byte            | idle          |
| after ESC     | `O`                                                                         | nothing (held back) | after `ESC O` |
| after ESC     | any other, ESC included                                                     | the byte            | idle          |
| after `ESC O` | `A`, `B`, `C` or `D`, while the application has application cursor keys off | `[` and the letter  | idle          |
| after `ESC O` | any other, ESC included                                                     | `O` and the byte    | idle          |

- so only an ESC that arrives while idle starts a sequence: `ESC ESC O A` and `ESC O ESC O A` reach the
  application unchanged, while `ESC O A` becomes `ESC [ A` (verified on stock 1.4.0);
- a lone `ESC O` at the end of the input waits for the next key.
- Why: the server, not the client, knows the application's cursor key mode; the client never learns it.

### 9.3 Resizes

- Send a resize event (7.1) whenever the window size changes. The stock client sends one per change and drops its
  pending predictions. Like any state change it goes out no sooner than one send interval after the previous send
  (6.6), so up to 250 ms after the change (the interval is 250 ms until the first RTT sample).
- The client's screen size changes only when a server diff carries a resize item (followed by a full redraw);
  until then it keeps showing the previous size.
- Sizes must be at least 1x1 (7.2).

### 9.4 How input is acknowledged

- The server's ack field (5) names the newest client state it has; the client trims its sent list (6.4). The
  stock client's "last reply" notice (10.1) watches this.
- The echo ack (7.5) says the input was processed at least 50 ms ago.
- Nothing else confirms input.

## 10. What a stock client expects from a server (server role)

### 10.1 Timing [peer]

- Until the first server state with a number other than 0 arrives:
  - after 250 ms the client shows a status bar saying nothing was received from the server's UDP port;
  - after 15 s it gives up: it starts shutdown, exits, and prints that the connection failed and that the UDP
    port may be firewalled.
- After that the client never gives up on its own. It shows a status bar when:
  - no new server state arrived for more than 6.5 s: the age of the last contact, counting up each second (every
    3 s after a minute). The check runs when the client wakes up, so an idle client shows it up to 3 s late
    (verified: first shown as 9 seconds);
  - the newest client state the server acknowledged was sent more than 10 s ago while the server is still heard:
    the age of the last reply.
- So a server must send a new state number at least every few seconds even when idle (stock: every 3 s) and must
  acknowledge client states promptly (stock: within 100 ms of new data, and on every heartbeat).
- The client sends a state at least every 3 s and acks new server data within 100 ms (6.6).
- After 10 s without a round-trip success the client changes its source port (3.7); the server must follow.

### 10.2 How it uses what it receives [peer]

- It applies diffs as in 6.8 and 7.3 and always displays the newest held state, with its local overlays (12).
- Diff items: host bytes into its emulator (8.7); resize changes the screen size; echo ack feeds prediction.
- Its local terminal shows the synchronized title (prefixed), bell, clipboard (passed on as OSC 52 to the local
  terminal), and modes.

### 10.3 Shutdown and exit

- Server-initiated shutdown (6.11): the client acknowledges state 2^64-1 and exits cleanly.
- Client-initiated (user quit, signal, end of input): it sends target 2^64-1 until acknowledged, 16 sends or 10 s;
  without acknowledgment it warns that the server may still be running.
- If the server disappears without shutdown, the client waits indefinitely, showing the last-contact age, until the
  user quits.
- Every way a stock client ends: 6.13.

### 10.4 Inputs that make a stock client abort [peer]

- Host bytes that make its emulator reply (7.3); an echo ack lower than the base state's; a decompressed message
  that is not a valid sync message or diff; a fragment shorter than 10 bytes; inconsistent fragments; more than
  32768 fragments. All require the key, so only a buggy server can cause them.

## 11. What a stock server expects from a client (client role)

- First contact within 60 s of the connect line, else the server exits (2.7). The first new client state releases
  the shell; make it a resize with the real size (7.4).
- A state at least every few seconds (stock: 3 s heartbeat). The server's 40 s detach (3.7) and its optional idle
  timeout (`MOSH_SERVER_NETWORK_TMOUT`, which counts time since the newest client state) both see heartbeats.
- Acknowledgments: while the client was heard within the last 10 s, the server resends unacknowledged screen
  updates every RTO + 100 ms when one state is unacknowledged, every send interval when several are; after that
  only with its 3 s heartbeat (6.6).
- The server never initiates contact; while detached it waits for the client. The client may change address and
  port at any time (3.7).
- How the server ends, attached, detached or before any client, and what ends the application side: 6.13.
- Inputs that make a stock server abort: a resize smaller than 1x1; a decompressed message that is not a valid
  sync message or input diff; a fragment shorter than 10 bytes; inconsistent fragments [peer].
- There is no limit on queued input; keep it reasonable.

## 12. Client-side features that are not on the wire

- These are what a stock client user sees; none of it is protocol. A new client designs its own.
- Local echo ("prediction"): typed characters and cursor moves appear at once, before the server echoes them;
  wrong guesses are taken back. Modes: adaptive (only when the link is slow, default), always, never,
  experimental; predicted characters are underlined while the link is slow; insert or overwrite style. It relies
  on the echo ack (7.5) and on the send interval.
- Status bar: the top row is replaced by a bar (white bold text on blue) for connection notices, last-contact and
  last-reply ages, network or crypto errors, and the escape key help; the cursor is hidden if it sits on that row.
- Escape key (default Ctrl-^): then `.` quits, Ctrl-Z suspends, `^` (or the escape key's own letter) sends the
  escape key itself, any other key sends both. A printable escape key only counts right after Enter.
- Window title prefix `[mosh] `; Ctrl-L repaints the local terminal (and is also sent); input of more than 100
  bytes at once is treated as a paste and not predicted; the local terminal uses its alternate screen while mosh
  runs.

## 13. Mosh's choices and limitations (summary)

| area                 | mosh does                                                                                                                                                                                                                                                                       | protocol needs                     | note for a general design                                                                |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------- | ---------------------------------------------------------------------------------------- |
| what is synced       | visible screen, pen, cursor, a few modes, title, clipboard, bell                                                                                                                                                                                                                | any state type works (6)           | scrollback, alternate screen, more modes are possible in a new mode                      |
| emulator subset      | 8.7                                                                                                                                                                                                                                                                             | stock client renders only this     | server output for stock clients must stay inside it                                      |
| widths               | server's C library, per character                                                                                                                                                                                                                                               | client must match the server       | 8.6.2, 8.6.3                                                                             |
| send budget          | 1252 (IPv4), 1216 (IPv6), 500 fallback                                                                                                                                                                                                                                          | at most 2048 to a stock peer       | could probe the path                                                                     |
| message size         | 4 MiB decompressed, 32768 fragments                                                                                                                                                                                                                                             | same limits toward stock peers     |                                                                                          |
| reassembly           | one message at a time                                                                                                                                                                                                                                                           | none                               | keeping several helps under reordering                                                   |
| sent states          | 32, drop 16th from newest                                                                                                                                                                                                                                                       | none                               |                                                                                          |
| received states      | 1024, then 15 s quench                                                                                                                                                                                                                                                          | none                               |                                                                                          |
| frame rate           | SRTT/2 in 20..250 ms                                                                                                                                                                                                                                                            | none                               |                                                                                          |
| heartbeat            | 3 s                                                                                                                                                                                                                                                                             | stock client warns after 6.5 s     |                                                                                          |
| detach               | 40 s                                                                                                                                                                                                                                                                            | none                               |                                                                                          |
| port hop             | 10 s, keep 10 sockets, 60 s                                                                                                                                                                                                                                                     | server must follow                 |                                                                                          |
| RTO                  | 50..1000 ms                                                                                                                                                                                                                                                                     | none                               |                                                                                          |
| ECN                  | 500 ms penalty                                                                                                                                                                                                                                                                  | none                               |                                                                                          |
| padding              | 0..16 random bytes                                                                                                                                                                                                                                                              | none                               |                                                                                          |
| back to acked screen | if the screen returns to the acknowledged state while a newer state is unacknowledged, the diff from the acknowledged state is empty and stock sends nothing until its ack timer fires (or an ack arrives); the client shows the newer state meanwhile (verified: about 100 ms) | none                               | sending that empty diff at once with a new number is correct and shows the screen sooner |
| ports                | 60001..60999                                                                                                                                                                                                                                                                    | none                               |                                                                                          |
| versioning           | number 2 forever                                                                                                                                                                                                                                                                | must send 2, must accept 2         | no feature negotiation exists                                                            |
| known bugs           | 8.6.1, 8.6.4, 8.6.10, 8.6.11, 8.6.13                                                                                                                                                                                                                                            | avoid in output; tolerate in input |                                                                                          |

## 14. Version differences

| behavior                            | 1.3.2                                                                                        | 1.4.0 (current release)          | later unreleased source  |
| ----------------------------------- | -------------------------------------------------------------------------------------------- | -------------------------------- | ------------------------ |
| protocol version field              | 2                                                                                            | 2                                | 2                        |
| RGB colors                          | not understood: `38;2;r;g;b` is read as separate codes (r, g, b become attributes or colors) | supported                        | supported                |
| pen sequence                        | `CSI 0;...m` plus separate `CSI 38;5;i m` / `CSI 48;5;i m`                                   | one `CSI 0;...m`                 | same as 1.4.0            |
| clipboard (OSC 52)                  | not synced                                                                                   | synced                           | synced                   |
| consecutive resizes                 | first one applied                                                                            | last one applied                 | last one applied         |
| shell release                       | line feed into the pty (visible)                                                             | line feed into the pty (visible) | private pipe (invisible) |
| hyperlinks (OSC 8)                  | ignored                                                                                      | ignored                          | synced                   |
| bracketed paste, mouse, focus modes | synced                                                                                       | synced                           | synced                   |

- Every release since 1.0 uses protocol version 2 and the same datagram, fragment and sync formats; the
  differences are all in the terminal layer and in server behavior.
- A client cannot tell 1.3.2 from 1.4.0 on the wire, except by what the server sends.

## 15. Checklists

### 15.1 Client role (talking to a stock mosh-server)

- Start the server over ssh (2.1 to 2.3), parse the connect line (2.4), decode the key (2.5), use the address ssh
  connected to (2.6).
- Datagrams: OCB with nonce = 4 zero bytes + direction bit 0 + sequence (3.1 to 3.3); timestamps and replies
  (3.4); RTT for your own pacing (3.5); drop and in-order rules (3.6); optional port hops (3.7); at most 1252
  bytes over IPv4 (3.8).
- Messages: zlib, then fragments (4.1, 4.2); reassembly that tolerates loss and reordering (4.3).
- Sync: the sync message (5); increasing numbers (6.2); sent list and acks (6.3, 6.4); a base the server can have
  (6.5); timers, including the 3 s heartbeat and the 100 ms delayed ack (6.6); receive rules (6.8); shutdown
  (6.11).
- Input: state 0 empty; first event a resize with the real size (7.4); keys as in 9.1; never a size below 1x1.
- Screen: state 0 = blank screen of the server's starting size (7.4); a full emulator copy per held state (8.2);
  items in order (7.3); emulator rules 8.5; traps 8.6 (1 to 7 matter most).
- Show the newest held state; use echo acks for local echo, if you do local echo (7.5, 12).

### 15.2 Server role (serving a stock mosh-client)

- Print the connect line exactly (2.4) with a canonical key (2.5); learn the client's address from authenticated
  in-order datagrams and follow it (3.7); exit if no client shows up (stock: 60 s).
- Same datagram, message and sync layers with direction bit 1; echo the client's timestamps (3.4); acknowledge
  client states promptly and send a new state number at least every 3 s (6.6, 10.1).
- Input: apply events in order; of consecutive resizes only the last; translate `ESC O A..D` by the application's
  cursor key mode (9.2); record echo acks (7.5).
- Screen: an own screen model; host bytes per (base, new) pair (8.3, 8.8); never queries; never a decreasing echo
  ack; a resize item and full redraw for every diff from base 0 (7.4); stay within 8.4; avoid traps 8.6.1 and 8.6.4.
- Shutdown handshake when the session ends (6.11).

## 16. Worked example

### 16.1 Setup

- Stock mosh 1.4.0 binaries on one machine, loopback only, with a UDP relay between client and server that recorded
  every datagram with its time and direction.
- Server: `mosh-server new -i 127.0.0.1 -p 60001 -- /bin/cat`, started without a terminal (so its state 0 is
  80x24 and no CR LF LF precedes the connect line). Its whole standard output was the single line
  `MOSH CONNECT 60001 nm06PZNqgMup9qjsotif/A`.
- Client: `mosh-client` on a 20x5 pseudo-terminal with that key in `MOSH_KEY`.
- Script: wait 1.5 s; type `hi`; wait; type CR; wait; resize the client to 24x6; wait; type Ctrl-D (`cat` ends,
  the server shuts down).
- Decryption used an independent RFC 7253 implementation (OpenSSL), decompression a standard zlib inflater.

### 16.2 Datagram 0, byte by byte (client to server)

- Bytes 0..7 `00 00 00 00 00 00 00 00`: direction 0 (client to server), sequence 0. OCB nonce = `00 00 00 00`
  followed by these 8 bytes.
- Bytes 8..57: ciphertext (50 bytes); bytes 58..73: tag.
- Plaintext (50 bytes):
  - `e8 80`: timestamp 59520 (the client's clock in ms, modulo 65536); `ff ff`: no timestamp to reply to yet;
  - `00 00 00 00 00 00 00 01`: message id 1; `80 00`: last fragment, index 0;
  - `78 9c ...` (36 bytes): one zlib stream.
- Message (28 bytes after inflating):
  - `08 02` version 2; `10 00` base 0; `18 01` target 1; `20 00` ack 0; `28 00` floor 0;
  - `32 08` diff, 8 bytes: `0a 06` item of 6 bytes, `1a 04` resize of 4 bytes, `28 14` columns 20, `30 05` rows 5;
  - `3a 06` padding, 6 random bytes `07 14 cd 1f 92 13`.
- Meaning: client state 1 = "the window is 20x5". It is also the event that releases the shell.

### 16.3 Datagram 1 (server to client)

- `80 00 00 00 00 00 00 00`: direction 1, sequence 0 (each direction counts on its own).
- Timestamp `e8 82` = 59522; reply `e8 80` = 59520, the client's timestamp, held 0 ms.
- Message id 1, single fragment. Message (159 bytes): version 2, base 0, target 1, `20 01` ack 1 (the client's
  state 1), floor 0, then `32 8f 01`: a 143-byte diff:
  - item `0a 06 1a 04 28 14 30 05`: resize to 20x5;
  - item `0a 84 01` (132 bytes) holding `12 81 01` (host bytes, 129 bytes) holding `22 7f`: 127 bytes of output;
  - then `3a 01 7b`: one byte of padding.
- Meaning: the server's state 0 was 80x24, the client's resize made it 20x5, so this diff carries a resize and a
  full redraw (8.3 part 5): reset the region, reset the pen, home, erase, hide the cursor, erase each of the 5 rows,
  cursor to 1;1, show it, pen, and the four mode groups.

### 16.4 The rest of the session

- Datagrams 2 to 4: the client's delayed ack (100 ms after datagram 1; its reply field 59623 = 59522 + 101 ms
  held) is an empty diff with a new number (2). The server's state 2 carries echo ack 1 (50 ms after the resize
  event was processed) and the 1.4.0 shell-release LF (2.7). The client acks it.
- Datagrams 5 to 8: typing `hi` makes client state 4 (base 2, the acknowledged state). 8 ms later the server's
  state 3 shows the pty's echo `hi`. 50 ms later state 4 adds echo ack 4, but its diff starts from base 2 (the
  acknowledged state), repeating `hi`: from base 3 it would have been 6 bytes, from base 2 it is 14, less than 100
  bytes more (6.5).
- Datagrams 9 to 12: CR; `cat` prints the line back. Host bytes: hide the cursor, CR LF, `hi`, CR LF, show the
  cursor. Again the echo ack follows 50 ms later in a diff from the acknowledged base.
- Datagrams 13 to 15: the client resizes to 24x6 (client state 8); the server answers with resize 24x6 and a full
  redraw, then echo ack 8.
- Datagrams 17 to 20: Ctrl-D ends `cat`; the server shuts down: target 2^64-1, sent twice 20 ms apart (the send
  interval, RTT is near 0 here). The client's state 11 acknowledges 2^64-1; both exit.

### 16.5 All datagrams

- `ms`: time since start; `seq`: sequence number; `len`: datagram length; `ts`, `reply`: the two timestamps;
  `base`, `target`, `ack`, `floor`: sync message fields.

- Key (connect line): `nm06PZNqgMup9qjsotif/A` = bytes `9e 6d 3a 3d 93 6a 80 cb a9 f6 a8 ec a2 d8 9f fc`.

| #   | ms     | dir | seq | len | ts    | reply | base | target | ack    | floor | diff                                                                                                                                                                                                                                                    |
| --- | ------ | --- | --- | --- | ----- | ----- | ---- | ------ | ------ | ----- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 0   | 14.7   | c2s | 0   | 74  | 59520 | 65535 | 0    | 1      | 0      | 0     | resize 20x5                                                                                                                                                                                                                                             |
| 1   | 19.0   | s2c | 0   | 146 | 59522 | 59520 | 0    | 1      | 1      | 0     | resize 20x5; host bytes `ESC[r ESC[0m ESC[H ESC[2J ESC[?25l ESC[K LF ESC[K LF ESC[K LF ESC[K LF ESC[K ESC[1;1H ESC[?25h ESC[0m ESC[?2004l ESC[?1003l ESC[?1002l ESC[?1001l ESC[?1000l ESC[?1004l ESC[?1015l ESC[?1006l ESC[?1005l`                      |
| 2   | 119.4  | c2s | 1   | 72  | 59627 | 59623 | 1    | 2      | 1      | 1     | (empty)                                                                                                                                                                                                                                                 |
| 3   | 119.6  | s2c | 1   | 73  | 59627 | 59627 | 1    | 2      | 2      | 1     | echo ack 1; host bytes `LF`                                                                                                                                                                                                                             |
| 4   | 220.0  | c2s | 2   | 75  | 59727 | 59727 | 2    | 3      | 2      | 2     | (empty)                                                                                                                                                                                                                                                 |
| 5   | 1509.0 | c2s | 3   | 75  | 61016 | 65535 | 2    | 4      | 2      | 2     | keys `hi`                                                                                                                                                                                                                                               |
| 6   | 1517.4 | s2c | 2   | 82  | 61025 | 61025 | 2    | 3      | 4      | 2     | host bytes `hi`                                                                                                                                                                                                                                         |
| 7   | 1566.7 | s2c | 3   | 78  | 61074 | 65535 | 2    | 4      | 4      | 2     | echo ack 4; host bytes `hi`                                                                                                                                                                                                                             |
| 8   | 1618.1 | c2s | 4   | 65  | 61125 | 61125 | 4    | 5      | 4      | 4     | (empty)                                                                                                                                                                                                                                                 |
| 9   | 2209.1 | c2s | 5   | 84  | 61716 | 65535 | 4    | 6      | 4      | 4     | keys `CR`                                                                                                                                                                                                                                               |
| 10  | 2217.5 | s2c | 4   | 86  | 61725 | 61725 | 4    | 5      | 6      | 4     | host bytes `ESC[?25l CR LF hi CR LF ESC[?25h`                                                                                                                                                                                                           |
| 11  | 2266.8 | s2c | 5   | 87  | 61774 | 65535 | 4    | 6      | 6      | 4     | echo ack 6; host bytes `ESC[?25l CR LF hi CR LF ESC[?25h`                                                                                                                                                                                               |
| 12  | 2318.1 | c2s | 6   | 62  | 61825 | 61825 | 6    | 7      | 6      | 6     | (empty)                                                                                                                                                                                                                                                 |
| 13  | 2909.2 | c2s | 7   | 73  | 62416 | 65535 | 6    | 8      | 6      | 6     | resize 24x6                                                                                                                                                                                                                                             |
| 14  | 2917.6 | s2c | 6   | 164 | 62425 | 62424 | 6    | 7      | 8      | 6     | resize 24x6; host bytes `ESC[r ESC[0m ESC[H ESC[2J ESC[?25l ESC[K LF hi ESC[K CR LF hi ESC[K CR LF ESC[K LF ESC[K LF ESC[K ESC[4;1H ESC[?25h ESC[0m ESC[?2004l ESC[?1003l ESC[?1002l ESC[?1001l ESC[?1000l ESC[?1004l ESC[?1015l ESC[?1006l ESC[?1005l` |
| 15  | 2967.8 | s2c | 7   | 79  | 62475 | 65535 | 7    | 8      | 8      | 6     | echo ack 8                                                                                                                                                                                                                                              |
| 16  | 3018.2 | c2s | 8   | 74  | 62525 | 62525 | 8    | 9      | 8      | 8     | (empty)                                                                                                                                                                                                                                                 |
| 17  | 3809.4 | c2s | 9   | 82  | 63317 | 65535 | 8    | 10     | 8      | 8     | keys `U+0004`                                                                                                                                                                                                                                           |
| 18  | 3809.7 | s2c | 8   | 72  | 63317 | 63317 | 8    | 2^64-1 | 10     | 8     | (empty)                                                                                                                                                                                                                                                 |
| 19  | 3829.9 | s2c | 9   | 70  | 63337 | 65535 | 8    | 2^64-1 | 10     | 8     | (empty)                                                                                                                                                                                                                                                 |
| 20  | 3829.9 | c2s | 10  | 72  | 63337 | 63337 | 10   | 11     | 2^64-1 | 10    | (empty)                                                                                                                                                                                                                                                 |

#### Datagram 0, layer by layer

```text
datagram (74 bytes):
00 00 00 00 00 00 00 00 55 4b 64 03 22 ad 2b af
c1 c0 15 c2 de cb 4a d4 b8 32 fd 5d f8 1f 28 0b
57 af d2 fd e4 0d 9e 95 52 d4 34 35 0a 19 f9 9e
e0 5e c9 4a 75 9a cb 72 d4 78 87 6b d2 c5 17 30
25 f7 5f dc 93 60 0b cf 1d f3

plaintext after OCB (50 bytes):
e8 80 ff ff 00 00 00 00 00 00 00 01 80 00 78 9c
e3 60 12 60 90 60 54 60 d0 60 30 e2 e0 62 93 62
d1 10 31 60 b5 62 63 17 39 2b 3f 49 18 00 1d c8
03 41

message after zlib (28 bytes):
08 02 10 00 18 01 20 00 28 00 32 08 0a 06 1a 04
28 14 30 05 3a 06 07 14 cd 1f 92 13
```

#### Datagram 1, layer by layer

```text
datagram (146 bytes):
80 00 00 00 00 00 00 00 eb 5b fb e1 ca 79 15 b8
3a 52 af 27 fa 0f cb bd d4 20 93 7f 1d d9 b4 43
0a c0 1e e9 17 a3 f7 84 8a 4a 6b 37 c5 65 18 0b
27 22 b4 d2 a6 f1 5c 0f 5d 8d 10 16 d4 7b 11 63
a6 e3 7a 99 0a dc 7a 8c db 9d 06 98 86 22 3c 44
ed 7e 43 7b c1 82 5c 42 b0 7e 62 64 6f 2d 7f d4
23 57 5d 5f d0 45 4f 9b 20 ce 91 fd c6 90 04 66
c8 ef c6 a6 ae 08 42 94 5a 05 ce 78 dc ac 12 94
aa b3 82 d0 60 60 0d 6c 9b 10 84 ca 92 3c 89 79
f9 96

plaintext after OCB (122 bytes):
e8 82 e8 80 00 00 00 00 00 00 00 01 80 00 78 9c
e3 60 12 60 90 60 54 60 d4 60 30 ea 67 e4 62 93
62 d1 10 31 60 e5 6a 61 14 6a 64 54 aa 97 8e 2e
92 8e 36 c8 95 8e f6 90 8e 36 f2 92 8e b6 37 32
cd 91 8e f6 e6 42 c3 d2 d1 86 d6 86 1e 60 e9 0c
88 7a 7b 23 03 03 13 a0 52 7b 43 03 03 63 28 6d
04 a5 0d a1 b4 01 94 86 aa 33 34 85 f2 cd a0 b4
69 8e 15 63 35 00 e2 fc 22 7c

message after zlib (159 bytes):
08 02 10 00 18 01 20 01 28 00 32 8f 01 0a 06 1a
04 28 14 30 05 0a 84 01 12 81 01 22 7f 1b 5b 72
1b 5b 30 6d 1b 5b 48 1b 5b 32 4a 1b 5b 3f 32 35
6c 1b 5b 4b 0a 1b 5b 4b 0a 1b 5b 4b 0a 1b 5b 4b
0a 1b 5b 4b 1b 5b 31 3b 31 48 1b 5b 3f 32 35 68
1b 5b 30 6d 1b 5b 3f 32 30 30 34 6c 1b 5b 3f 31
30 30 33 6c 1b 5b 3f 31 30 30 32 6c 1b 5b 3f 31
30 30 31 6c 1b 5b 3f 31 30 30 30 6c 1b 5b 3f 31
30 30 34 6c 1b 5b 3f 31 30 31 35 6c 1b 5b 3f 31
30 30 36 6c 1b 5b 3f 31 30 30 35 6c 3a 01 7b
```

#### Datagram 5, layer by layer

```text
datagram (75 bytes):
00 00 00 00 00 00 00 03 df 61 1a 73 af ec 14 57
44 4a 69 33 d5 05 fd 0c b8 69 69 71 06 47 4e bb
94 5d 92 53 2b ec ed 59 94 3a 7d 5f 8a b8 c4 a1
6b 7b 66 3c 87 e2 7b 23 a5 c0 b4 e1 08 ab ce 5e
78 cc 96 0d d6 4c 0e d7 8f 25 78

plaintext after OCB (51 bytes):
ee 58 ff ff 00 00 00 00 00 00 00 04 80 00 78 9c
e3 60 12 60 92 60 51 60 d2 60 32 e2 e0 62 13 62
51 62 ca c8 b4 62 e7 8c be 7b fd f5 3c 76 00 2d
a3 05 c3

message after zlib (29 bytes):
08 02 10 02 18 04 20 02 28 02 32 08 0a 06 12 04
22 02 68 69 3a 07 09 5b dd d7 eb 9e 07
```

#### Datagram 7, layer by layer

```text
datagram (78 bytes):
80 00 00 00 00 00 00 03 6a 59 b6 93 c5 6c be 35
0a c7 db 16 bb d1 46 99 b8 fc 0e d3 0d 1f f4 b0
fb f1 c1 3e 13 a4 bf 08 2a 64 7b f5 5f c1 c3 33
15 68 5c b0 f6 fc 1f 6c e0 a7 cb 4a b0 fe b6 0b
b0 01 09 eb 71 58 e5 10 18 c7 47 24 6a fc

plaintext after OCB (54 bytes):
ee 92 ff ff 00 00 00 00 00 00 00 04 80 00 78 9c
e3 60 12 60 92 60 51 60 d1 60 32 e2 e3 62 b1 62
72 60 e1 62 13 62 51 62 ca c8 b4 62 f1 5b 56 e6
0c 00 2c 3a 04 5b

message after zlib (32 bytes):
08 02 10 02 18 04 20 04 28 02 32 0e 0a 04 3a 02
40 04 0a 06 12 04 22 02 68 69 3a 04 4e a6 76 43
```

#### Datagram 18, layer by layer

```text
datagram (72 bytes):
80 00 00 00 00 00 00 08 37 89 a9 e4 12 f8 7e dd
35 00 d3 24 65 1d d5 aa 12 7a 84 35 fe 2f 56 2e
a7 34 aa 35 ed 13 af bc c9 0a 91 61 c8 53 93 2e
98 b5 18 c7 e0 b4 9a 86 e3 74 99 1d 57 7d c5 27
d4 ee 20 11 ee bc 4c f8

plaintext after OCB (48 bytes):
f7 55 f7 55 00 00 00 00 00 00 00 09 80 00 78 9c
e3 60 12 e0 90 f8 0f 03 8c 0a 5c 1a 1c 46 0c 56
9c 7e 4f d2 5a 0b aa e7 4b da 03 00 f6 23 0e 01

message after zlib (32 bytes):
08 02 10 08 18 ff ff ff ff ff ff ff ff ff 01 20
0a 28 08 32 00 3a 09 4e e4 66 85 70 7b 9f 19 3f
```
