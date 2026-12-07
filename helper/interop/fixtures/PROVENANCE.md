# Stock mosh sessions

Recorded in Dispatch's protocol bed (`helper/bed`, its `--record` option) by `helper/interop/generate.py`:
`generate.py capture --out DIR --codex CODEX` runs each cell once (run 0: netem seed 1), then
`generate.py fixtures DIR` writes these files. A re-capture is a new recording (keys and timing differ), not a
byte-equal copy. Nothing here comes from mosh's source: it is mosh as a user runs it, observed on the wire and on the
client's screen.

Tools, as installed where the corpus was captured:

- mosh: `mosh 1.4.0 [build mosh 1.4.0]`
- tmux: `tmux 3.5a`
- bash: `GNU bash, version 5.2.37(1)-release (x86_64-pc-linux-gnu)`
- less: `less 668 (GNU regular expressions)`
- codex: `codex-cli 0.160.1`

Each file is `PROFILE-TARGET.txt` (both in `helper/bed/cases.json`). Datagrams per sender: sent / lost (never
received) / late (received after one sent later). A datagram sent as the bed went down shows as lost.

| file | exercises | seed | client sent / lost / late | server sent / lost / late | client as the server saw it | bytes |
| ---- | --------- | ---- | ------------------------- | ------------------------- | --------------------------- | ----- |
| `clean-shell.txt` | start, typing and its echo, a 20000-line burst, idle spells | 1 | 42 / 0 / 0 | 46 / 0 / 0 | 192.0.2.1:56091 | 31391 |
| `clean-screen.txt` | updates over several datagrams; every SGR form, wide and combining characters; resizes; an alternate screen | 1 | 7 / 0 / 0 | 18 / 0 / 0 | 192.0.2.1:59884 | 59286 |
| `clean-codex.txt` | a real TUI (Codex): colors, cursor moves, partial redraws | 1 | 32 / 0 / 0 | 38 / 0 / 0 | 192.0.2.1:50828 | 31205 |
| `packet-loss-shell.txt` | lost keystrokes and lost screen updates | 1 | 31 / 3 / 0 | 59 / 7 / 0 | 192.0.2.1:44476 | 32370 |
| `packet-loss-screen.txt` | lost pieces of updates over several datagrams | 1 | 9 / 1 / 0 | 92 / 14 / 0 | 192.0.2.1:41357 | 242789 |
| `reorder-screen.txt` | pieces of an update arriving out of order | 1 | 7 / 0 / 0 | 21 / 1 / 7 | 192.0.2.1:34711 | 67045 |
| `roam-shell.txt` | the client's address changes (the server sees a new NAT mapping) | 1 | 67 / 1 / 0 | 95 / 0 / 0 | 192.0.2.1:35223, 192.0.2.1:45755 | 61423 |
| `blackout-45s-shell.txt` | 45 s with nothing getting through either way | 1 | 429 / 389 / 0 | 79 / 14 / 0 | 192.0.2.1:39132, 192.0.2.1:43264 | 150913 |
| `nat-sleep-shell.txt` | the client frozen for 150 s (a device asleep), then back | 1 | 63 / 1 / 0 | 563 / 0 / 0 | 192.0.2.1:41170, 192.0.2.1:56864 | 339599 |
| `nat-idle-shell.txt` | 150 s with nobody typing | 1 | 113 / 1 / 0 | 143 / 0 / 0 | 192.0.2.1:50500 | 86849 |

## Format

One session per file, UTF-8 lines. Header lines first (`NAME VALUE`): `mosh` (version), `cell` and `profile` (the
bed's cell and its profile, JSON), `transport` (the client's command), `client` and `server` (the argv of
mosh-client and mosh-server, JSON), `key` (the session key, `MOSH_KEY`), `damaged` (only when the link changed
datagrams on the way: how many; they are left out, as their receivers drop them). Then timed lines, `MICROSECONDS KIND ...`,
in time order, counted from the start of the first step (its keys open the client's terminal). Bytes are hex.

- `send ID SIDE SRC DST TOS BYTES`: SIDE (`client`, `server`) sent UDP datagram ID (numbered in send order) from
  SRC to DST (`address:port` as SIDE saw them: the server sees the client behind a NAT), IP TOS byte, the payload.
- `recv ID SIDE SRC DST TOS`: SIDE received datagram ID. A datagram without one was lost; two are a duplicate.
- `keys BYTES`: what the bed typed into the client's terminal, not always what the client sent: keys typed before the
  client made its terminal raw went through the terminal's line discipline first (in `clean-codex.txt` the first
  line's CR reached the client as LF).
- `size COLUMNS ROWS`: when the bed resized the client's terminal (the first line: its size when it opened). The
  client learns of it and sends it at its own pace (in `clean-screen.txt`, about 230 ms later).
- `screen COLUMNS ROWS X Y VISIBLE`: the client's terminal showed a new screen (cursor at X, Y; VISIBLE 1 or 0),
  then a `row N TEXT` for each row that differs from the previous screen's (rows start empty; a resize keeps the
  first ROWS rows); TEXT is the row as tmux renders it with SGR attributes (`capture-pane -e`), backslash and
  control characters written as `\xHH`. tmux carries the SGR pen from one row into the next (read a screen's rows
  as one stream) and leaves out trailing spaces, styled or not. `title TEXT`: the terminal's title changed.
- `step NAME`: the bed's step began (`helper/bed/cases.json`); `event KIND [SECONDS]` and `end KIND`: the
  profile's or step's event (blackout, roam, idle, sleep, `pause SIDE`: that side's processes
  stopped) began and ended; KIND may have several words.

Times: datagrams by the kernel as they passed the router's end of each side's cable (the cables add no delay): when
they were on the wire, not when a process read them from its socket; keys, sizes and steps when the bed acted;
screens when the client's terminal answered for them (after its output).
