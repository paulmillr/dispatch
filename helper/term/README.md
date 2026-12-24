# dispatch-protocol-term

A terminal as a pure state machine: pty output in; screen state, replies and events out; the state's changes since a
version as self-contained units; a replica that applies them in any order; a renderer that turns one state into
another as bytes for a given receiving terminal; encoders for the user's input. No I/O, no clock, no threads. It
depends on `helper/protocol/zstd` (the scrollback's blocks) and `helper/protocol/messages` (the definitions' frames,
SHA-256). Reference behavior: Ghostty, upstream and the app's Swift port in `Vendor/Term`.

## Use

```rust
let mut term = Term::new(Config { cols: 80, rows: 24, ..Config::default() });
let replies = term.feed(pty_output);          // write `replies` back to the program
term.resize(120, 40);
let units = term.changes(acked_version);      // send these (frame first)
let mut replica = Replica::new();             // the receiving side
for unit in units { replica.apply(unit); }    // any subset, any order
let shown = replica.snapshot();               // always a state the terminal had
let bytes = render(Some(&old), &new, &Target::MOSH, &config); // for a terminal showing `old`
let keys = key(&KeyEvent { .. }, &term.frame().display.modes, &Keyboard::default());
let bytes = term.blob(&placement.image.hash);   // an image's (or a clipboard's) bytes: sent apart from the units
replica.put(bytes.to_vec());                    // the receiving side takes them (checked by their hash)
let mut scanner = Scanner::new(&config);        // a pane's announcements alone (Announcements, below)
for note in scanner.scan(all_output) { term.note(note); }
term.draw(screen_output);                       // the screen and meta from what the screen takes
```

- `Term` is `Clone`: a client of a state-sync protocol may keep one per held state.
- **Grids** have 1 to 4096 columns and rows and at most 262,144 cells per buffer; a larger request loses rows after
  its width is clamped. DECCOLM changes the live buffers to 80 or 132 columns when that fits, clears the screen and
  homes the cursor; history keeps its width until a regular resize reflows it.
- **`Config`** defaults that surprise: `images` is 0 (kitty graphics off, as the app's setting), `title_report` is off
  (CSI 21 t), `checksum` is None (DECRQCRA unanswered), and color queries go unanswered until the viewer's colors are
  given. Title and checksum replies also need extended `answers`.
- **`Profile`** is how bytes are read. `GHOSTTY`: program output. `MOSH_SERVER`: program output on a server whose
  viewer is a stock mosh client (no clustering, every code point kept, wcwidth's widths). `MOSH`: host bytes from a
  stock mosh server, where the column past the last one counts as its frame generator counts it
  (helper/protocol/ssp/spec.md 8.6, traps 1 and 4). Never read program output with `MOSH`.
- **`Answers`** is what programs' queries get, so that a terminal advertises only what its viewer can deliver:
  `GHOSTTY`, or `MOSH` (a stock mosh server's set, helper/protocol/ssp/spec.md 8.7).
- **Input** (`input::{key, paste, focus, mouse}`) is a pure function of `Modes`, which every frame carries, so either
  side can encode. `Keyboard` is the viewer's policy and does not depend on the host: `macos`, and Option as Alt
  (`Alt`). The default is macOS with both Option keys as Alt. Then super with a character sends nothing, and alt's ESC
  goes before a single byte of text, else before the key's unshifted character. Composition (preedit) emits nothing
  but requested kitty modifier keys.
- **Clipboard reads and drops**: `answer(paste, contents or an error)` gives the program's bytes for an
  `Event::Paste`, `offer` a paste for a program that asked for paste events (mode 5522). `Term::drag`, `drop` and
  `leave` report the viewer's drags to a program that takes them (kitty's OSC 72). Remote transfers and drags out are
  refused, as in Ghostty.
- **`frames::write`, `frames::read`**: units as the definitions' frames and back. Not carried: a frame's status
  version, log items' versions, bell events (the status counts them).

## State and changes

- A row is its cells (text, width, an index into the row's own table of style and hyperlink), its wrap flag, its
  prompt mark, an identity it keeps while it moves, and the version its content last changed. It needs nothing else,
  so it is a unit as it is.
- A frame names the size, the shown buffer, the cursor, the modes input encoding needs, and the versions of everything
  else: each buffer's layout (its rows and kitty placements as (id, version)), the meta (title, folder, colors a
  program set, its drop target), the status, and the position ranges of two logs, scrollback rows and events.
- Every call that changes something stamps it with the next version. `changes(v)` is the frame and every unit newer
  than `v`. A replica shows a frame only when it holds every unit the frame references at exactly that version, so it
  never shows rows from different moments; "newest wins" per unit alone would. When a change set's base is ahead of
  what it shows, it keeps what it shows.
- Version 1 is a new terminal; a replica at 0 holds nothing.
- Scrollback is an append-only series by position. A resize's rewrap starts a new run of positions. Lines a flood
  scrolls through between two reads never reach the screen state: a change set after a flood is one screen of rows.
- The scrollback is stored as the wire carries rows (`src/scrollback.rs`): the newest screen as it is, older rows in
  blocks of up to 16 KiB compressed with zstd. The budget counts what the rows take decoded, as Ghostty's counts
  uncompressed pages: blank rows compress to almost nothing, and a budget counted compressed held more rows than a
  resize, which decodes them all, had memory for. Past the budget the oldest block goes whole.
- Not replicated, since they change how later bytes are drawn and not what shows: pen, scroll region, tab stops,
  charsets, saved cursors, pending wrap. Synchronized output (mode 2026) is state: a sender should not publish while
  it is set.

## Announcements: events and status

What a program announces apart from its screen (`src/notes.rs`), read by the terminal and by a `Scanner` with the same
code.

- **Events**, each once in the event log: `Bell`, `Notify` (OSC 9 when it is not one of ConEmu's commands, OSC 777),
  `Copy` (a clipboard written: OSC 52, iTerm2's `1337;Copy=:`, OSC 5522; at most 8 MiB, its contents as blobs),
  `Paste` (a clipboard asked for), `Step` (a shell's step through a command, OSC 133 and ConEmu's 9;12), `Resize`
  (`CSI 8 ; rows ; cols t`).
- **The status**: the progress (OSC 9;4), the status records (OSC 7501, one per id; a new prompt or the program's exit
  ends working and blocked ones), whether the program reads a password, and the count of bells since the last `visit`.
  RIS clears the program's part. It is a unit of its own, drawn by `Status::render`.
- **A pane whose screen does not take every byte** (hidden, flooding): a `Scanner` reads all output, `Term::note`
  takes its notes and `Term::draw` the screen's bytes. A terminal is either fed (`feed`) or drawn with notes, never
  both. Fed the same bytes either way it holds the same state.
- **Why the status is apart from frames:** a scanner's status may be newer than the screen beside it, and a frame
  holding both would show two moments as one state. A frame names a status version only for delivery: a replica shows
  a frame once it holds a status at least that new, else a lost status would never be sent again.
- **Read and dropped on purpose, as Ghostty drops them** (not to be added without it): OSC 99 (kitty's notifications),
  OSC 66 (text sizing), OSC 3008, OSC 1, OSC 5 and 105's special colors, ConEmu's other OSC 9 commands, title push and
  pop. Tmux control mode (DCS 1000p) is the host's business (`helper/multiplexers`).

## Widths

- Widths are decided once, here, and travel in the state: a cell is narrow, the first or second cell of a wide
  character, or the spacer left at a row's end by a wide character that did not fit. A receiver never computes a
  width, so it cannot disagree.
- The table is Ghostty's (`src/unicode.bin`, Unicode 18.0.0) with its grapheme clustering (mode 2027, on by default).
- Without clustering every code point takes its own width and zero-width ones join the cell before. `Profile::wcwidth`
  is a stock mosh server's: a regional indicator takes one cell (glibc 1, Ghostty 2), and a variation selector joins
  any character.
- A cluster holds at most 32 code points; more are dropped, so a flood of combining marks costs constant time each.
- A target that computes widths itself says whether it clusters and whether its widths are wcwidth's. A cell it would
  lay out differently is degraded: two narrow code points in a wide cell become two cells; otherwise the first code
  point stays when it has the cell's width, else U+FFFD or U+FF1F. Half of a flag is never sent. A target cannot say
  which Unicode version it has, so characters newer than its table may still disagree.

## Renderer

- `render(a, b, target, config)` gives the bytes that turn a terminal showing `a` (None: a new one) into one showing
  `degrade(b, target)`. It feeds every byte it emits to a model of the receiver, so each choice is made on the
  receiver's exact state. It assumes, and leaves, the receiver's unreplicated state as a new terminal has it. A state
  the receiver shows already costs no bytes.
- **Text from a program or a host** in any string `render` emits (titles, icon name, folder, link ids and URIs,
  notifications, status record ids) loses its C0 and C1 controls and DEL (`osc_text`), and an OSC 52 selection is one
  of xterm's (`selection`, else `c`). Nothing a host sends can end such a string and start a sequence of its own in
  the terminal that reads it. The CLI viewer tells a host's events the same way.
- `Event::render(replica)` and `Status::render(a, b, target)` do the same for an event and for the status. A frame's
  prompt marks (OSC 133) end a receiver's working and blocked records as a new prompt would: after frame bytes holding
  `OSC 133`, render the status from None.
- A target is data: colors, style flags, underline kinds, hyperlinks, an alternate screen, titles, modes, and the
  optional shortcuts (scroll region with SU and SD, ECH, REP). States are degraded to what it shows, and shortcuts it
  lacks are never chosen. `Target::MOSH` is a stock mosh client (helper/protocol/ssp/spec.md 8.7).

## Kitty graphics

- As Ghostty: APC `G` query, transmit, display and delete; direct transmission in chunks; RGB, RGBA, PNG and zlib;
  image ids, numbers and placement ids; crop, offsets, z; relative placements 8 deep; virtual placements shown by
  unicode placeholder cells. Replies are Ghostty's word for word with `Answers::GHOSTTY`; a stock mosh viewer's
  answers have none.
- `Config::images` is the budget per screen; `Config::IMAGES` is the app's 64 MiB. `Term::set_images` turns them on or
  off while the terminal runs. Off, an APC `G` string is skipped: nothing is decoded, kept or answered, and nothing
  allocated grows with it.
- An image is kept as the program sent it and named by its SHA-256, once however many images name it.
- **Only an image's size is read**: a PNG's from its header (a compressed one's from its first 24 bytes, through at
  most 64 deflate blocks), raw data's from the command. No signature, chunk, CRC or length is checked. Whether an
  image shows is the viewer's to decide, and what is not read costs neither time nor memory. So an image is accepted
  unless its size cannot be read or passes a limit, where upstream also refuses one for its content.
- Limits: a side of 10,000 pixels, 400 MiB of image data and 65 MiB of payload text per command, 1024 images and 1024
  placements per screen. RGB counts 3 bytes per pixel, RGBA and an opaque PNG 4, or the original length when larger.
  Eviction follows Ghostty: transient images first, then those no placement shows, then the oldest. An image that
  cannot fit is refused (`ENOMEM`).
- A placement is a unit (`Unit::Placement`). Its place is a row of its screen by the row's identity (`At::Cell`, so
  scrolling changes no unit), a scrollback position (`At::History`), virtual (`At::Virtual`) or relative
  (`At::Parent`). A replica shows a frame only when it holds all its placements.
- What screen operations do to them (each checked against libghostty-vt): a full-screen scroll carries them into the
  scrollback; where none is kept, those on the leaving row go to the new top row. A scroll inside margins moves those
  wholly inside, clipped at the margins. IL, DL and a full-screen SD leave them where they are. ED 2 removes those
  shown and every image left unused; ED 22 first scrolls the rows into the scrollback; ED 3 brings those in the
  scrollback to the top left. A resize tracks them as it tracks the cursor. RIS removes all.
- Bytes travel apart from the units, below control and screens. `Term::blob(hash)` gives them. `Replica::put(bytes)`
  names them by their own SHA-256, so bytes can only show where they belong, and keeps unnamed ones up to 64 MiB,
  since bytes may come before their placement. `Replica::missing()` lists what is lacking; until it comes, a placement
  shows without its image. A clipboard event's bytes are blobs the same way.
- Drawing: `Snapshot::at` is a placement's first cell; `Placement::cells`, `pixels` and `drawn` are Ghostty's geometry
  for the frame's cell size, which is the host's, so an image covers the cells the host's cursor moved past. The order
  is z, then image id.
- A receiver with graphics (`Target::graphics`) is sent each image it lacks and its changed placements again; one
  begun above the screen is sent cut at its top. Without graphics, a placement's first row shows `[image WxH]` where
  those cells are empty, never over the program's text.

## Wire

- `Unit::encode(&self, out)` appends a unit's bytes. `Unit::decode(bytes)` reads the unit at the start of `bytes` and
  returns it with the bytes it took, or None for anything that is not one; it never panics. A unit is read on its own
  and delimits itself, so a protocol packs units into datagrams as it likes.
- Numbers are LEB128 varints; signed numbers are zigzagged. Unit kinds: 0 frame, 1 layout, 2 row, 3 meta, 4 scrollback
  row, 5 event, 6 placement, 7 status.
- A row: its width, (cells written << 1 | wrapped), the written cells' text (UTF-8, with markers for an erased cell, a
  cluster, a wide character, a spacer), its attributes as a table (each distinct one once: a byte with the colors'
  kinds and whether flags and a link follow, then those), and the runs of cells using each. Past the last written
  cell, cells are empty with default attributes.
- A layout: runs of consecutive ids and runs of equal versions, then its placements (each id from the one before, its
  version back from the layout's).
- A frame: the layouts', the meta's and the status's versions as distances back from its own, a cell's pixels.
- A status: the progress (state and percentage bytes), each record, whether it reads a password (a byte), the bell
  count.
- A placement: identity, version, the image's id, its hash (32 bytes), a byte (format, zlib, internal id, kind of
  place), size, length, placement id, the place, offset, crop, columns and rows, z.
- Each row carries its own attribute table on purpose: one table per session was smaller, but rows would then depend
  on another unit's arrival. Compressing each datagram is the protocol's to do and saves most.

## Validation

- **Upstream Ghostty** (`ghostty/`, libghostty-vt's C API; commands in helper/verify.md): after every piece of every
  stream it compares cells, rows, cursor, modes, colors, title, status, scrollback, kitty placements, replies and
  effects, and separately every key encoding. Two deliberate differences: a cursor waiting to wrap keeps that state
  after a resize leaves it off the last column, and keys follow Ghostty on macOS while the library is built for Linux.
- **The app's terminal** (`Vendor/Term`): `ghostty/swift/Glue.swift` puts it behind a C ABI for the same tool.
- **An independent reference screen** (`oracle/`): it never calls this crate. Its known differences are its own bugs:
  it keeps a DCS or OSC string open when ESC is not followed by `\`, its insert and delete line scrolls keep wrap
  flags, and it pulls the scrollback back whenever rows grow.
- **`cargo test`**: recorded streams cut anywhere give one state; a replica under loss, reordering and duplication
  shows only states the terminal had; `render` round trips between any two states and for lesser targets; a resize
  keeps every line; damaged and random input never panics. The vector code (`src/vector.rs`) is checked against plain
  loops.

## Benchmarks

`cargo bench --offline --bench bench` (parsing, changes, rendering) and `--bench wire` (encoding); `ghostty/` with
`bench` runs the streams through upstream, the app's terminal and this crate, and times the scanner
(helper/verify.md).

- On the x86-64 machine measured, against Ghostty b58ef1d, this crate built as Dispatch releases took all seven
  recorded streams faster, by 1.15x (agent TUIs) to 2.9x (line floods).
- At the release setting (`opt-level = "s"`) the compiler vectorizes none of the hot loops and inlines little. Hence
  the hand-written vector code, and `#[inline]` on the small functions the time goes through.
- A resize rewraps the whole scrollback, so its cost grows with the budget.

## Limits

Upstream features this crate does not have:

- Kitty graphics animation (`a=f`, `a=a`, `a=c`: ignored without a reply) and media other than direct (`t=f`, `t=t`,
  `t=s`: answered "EINVAL: unsupported medium"; this crate does no I/O).
- Checking an image's content, on purpose (Kitty graphics, above).
- Kitty's glyph protocol (APC `25a1`).

The renderer cannot tell a receiver three things no sequence sets alone: a pen that writes a prompt while no row of
the shown screen is marked (the cursor's row gets marked as a prompt start), a prompt's click way going back to none
(it stays until the receiver resets), and an empty cell carrying a style other than its background (it is drawn as an
erased cell).

Other:

- The working directory is the URL the program reported.
- Rows waiting to be encoded (up to a screen) and lines kept for reuse (up to a screen) are outside the scrollback's
  budget.
- `Answers::MOSH`'s DA1 and DA2 strings are not a stock server's: DA1 claims a plain VT220 and DA2 is Ghostty's. A
  black-box capture of a stock server's replies should replace them if they differ.

## Files

- `src/tables.py` writes `src/unicode.bin` from `Vendor/Term/tables/inputs`, and `src/keys.txt`, `src/x11.txt` and
  `src/terminfo.txt` from an upstream Ghostty checkout (b58ef1d).
- `fixtures/`: every `.stream` and `.expected` file is written by a script or by `ghostty/`; `fixtures/PROVENANCE.md`
  and `fixtures/apps/apps.md` name the writer, the source and the hashes. The app port's expectations in `resize.json`
  are historical: upstream is the resize contract (`resize-wrap.expected`).
  - `wide.stream` and `resize.stream`: `fixtures/ghostty.py`, from `wide.json` and `resize.json` with herdr 0.9.5.
  - `cases.stream`: `fixtures/cases.py`, from the `herdr.json` of an earlier helper's capture screen, which is not in
    this tree (SHA-256 0f68dba6...e9a2).
  - `source.stream` and `json.stream`: `fixtures/pty.py`. The first is `cat` of a source file that is not in this tree
    (SHA-256 99981dd7...08e7), the second `test/suites.json` compacted by Python's `json.dumps` (SHA-256
    545a38a0...f11c).
  - Every other `.stream` with a script of its name (`kitty.py`, `parity.py`, `limits.py`, ...): that script.
- `oracle/sweep.py` extracts every pty and herdr frame stream of the replay corpus for `oracle/` or `ghostty/`.
