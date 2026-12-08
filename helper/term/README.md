# dispatch-protocol-term

A terminal as a pure state machine: pty output in; screen state, replies and events out; the state's changes since a
version as self-contained units; a replica that applies them in any order; a renderer that turns one state into
another as bytes for a given receiving terminal; encoders for the user's input. No I/O, no clock, no threads; one
dependency, helper/protocol/zstd (Dispatch's vendored zstd, which sync uses too), for the scrollback's blocks. Reference
behavior: Ghostty (the app's Swift port in `Vendor/Term`, the helper's capture screen).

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

- `Term`: `new`, `feed`, `draw` (feed without announcements), `note` (a scanner's note), `exit` (the program
  ended), `resize`, `set_cell` (pixel size of a cell, for size reports and images' cells), `set_images` (kitty
    graphics on or off), `set_colors` (the viewer's colors), `set_identity` (a viewer's identity as the definitions
  carry it: its colors, answers and cell pixels), `set_scheme` and `set_visible` (the viewer's color scheme
  and visibility: reports for programs that asked), `visit` (a viewer visited the pane: the status's bells go to 0),
  `version`, `frame`, `changes(since)`, `scrollback(from)`, `events(from)`, `status`, `snapshot`,
  `restore(config, snapshot)`, `blob(hash)` (an image's or a clipboard's bytes); `Term` is `Clone` (a client of a
  state-sync protocol may keep one per held state).
- `Scanner`: `new(config)`, `scan(bytes)`, `exit()`, each giving `Note`s (`Note::Event(event, blobs)`,
  `Note::Status(status)`).
- Drag and drop (kitty's protocol, OSC 72, as Ghostty has it): a program's drop target is in the meta (`Drops`: the
  types it takes, its answer to the drag over it); the host writes the viewer's drags to it: `Term::drag(cell, pixel,
  operations, types)`, `Term::drop(cell, pixel, operations, items)` (the items are served when the program asks),
  `Term::leave()`, each returning the bytes for the program. As Ghostty: remote transfers and drags out are refused,
  the program's concluding operation only frees the held items.
- `Config`: size, the scrollback's budget in bytes (50,000,000 by default, the app's), events kept, cell pixels, the
  viewer's colors (none until given: color queries go unanswered), `answers`, XTVERSION text, answerback, `profile`,
  the terminfo name XTGETTCAP gives (`xterm-ghostty`), the viewer's scheme (`dark`) and visibility (`visible`),
  `images` (kitty graphics: bytes of images per screen buffer; 0, the default as the app's setting has it, turns the
  protocol off), `redraw` (a resize clears the prompt a shell redraws, as the app assumes; libghostty-vt does not),
  `title_report` (CSI 21 t, off by default), `checksum` (DECRQCRA and XTCHECKSUM: None disables replies, Some(flags)
  enables them with those reset flags). Title and checksum replies also require extended `answers`.
- Clipboard reads: `answer(paste, contents or an error)` (the bytes the program gets for an `Event::Paste`),
  `offer(primary, password, types)` (a paste for a program that asked for paste events, mode 5522).
- `Profile` (how bytes are read): `GHOSTTY` (program output, the default), `MOSH_SERVER` (program output on a server
  whose viewer is a stock mosh client: no clustering, every code point kept, widths as a C library's wcwidth),
  `MOSH` (host bytes from a stock mosh server, the client role: the same widths, and the column past the last one as
  the stock frame generator counts it, helper/protocol/ssp/spec.md 8.6 traps 1 and 4). Program output is never read with
  `MOSH`.
- `Answers` (what programs' queries get, so a terminal advertises only what its viewer can deliver): `GHOSTTY` (DA1,
  DA2, DSR, CPR, DECID, XTVERSION, DECRQM, DECRQSS, kitty flags, color scheme, size reports, colors once known) and
  `MOSH` (a stock mosh server's set: DA1 as a plain VT220, DA2, DSR 5, CPR; nothing else, helper/protocol/ssp/spec.md 8.7).
- `input::{key, paste, focus, mouse}`: pure functions of `Modes` (replicated in every frame), so the terminal's side or
  a
  receiver can encode. Keys: every key Ghostty encodes (characters, the named keys, F1 to F25, the keypad's keys with
  DECNKM and mode 1035, modifier and lock keys, caps and num lock as modifiers), xterm's PC-style function keys
  (Ghostty's table, `src/keys.txt`), ctrl and alt, fixterms `CSI u`, modifyOtherKeys 2, the kitty keyboard protocol (all
  five flags, alternate keys with an independent physical base layout key). `KeyEvent` separates the logical
  unshifted character, physical `base` (None means unknown) and `composing` (preedit). `Mods` includes Ghostty's side
  bits. `Keyboard` is the viewer's policy, independent of the host: `macos` and Option-as-Alt (`Alt::None`, `Both`,
  `Left`, `Right`). The default preserves macOS with both Option keys as Alt; set `macos: false` for other platforms.
  Composition emits nothing except requested kitty modifier keys. As Ghostty on macOS with option as alt:
  super with a character sends nothing, alt's ESC goes before a single byte of text, else before the key's unshifted
  character. Every key, set of modifiers and locks, action, text and mode is checked against libghostty-vt's key
  encoder (`ghostty/`, `keys` mode; built for Linux, it differs there in just those two ways).
- `render(a, b, target, config)`, `degrade(b, target, palette)`, `Status::render(a, b, target)`,
  `Event::render(replica)`, `Target::FULL`,
  `Target::MOSH`.
- Kitty graphics (below): `Config::images` (off by default, `Config::IMAGES` the app's limit), `Placement` (`cells`,
  `pixels`, `drawn`: its geometry for a cell size), `Snapshot::at` (where one is), `Snapshot::shown` (as they show),
    `Replica::put(bytes)`, `Replica::blob(hash)`, `Replica::missing()`, `Replica::status()`, `hash(bytes)` (SHA-256:
  what names a blob; Hash/hash are reexports of messages::sha256, shared with state trees and version pins).
- `Unit::encode(out)`, `Unit::decode(bytes)`: a unit as bytes and back (Wire).
- `frames::write(object, units)`, `frames::read(frames)`: units as the definitions' frames (helper/protocol/messages:
  term_frame with its log_ranges, layout, row, meta, placement, status, the scrollback and events logs) and back, headers
  packed by `messages::context::Packer`; not carried: a frame's status version, log items' versions, bell events (the
  status counts them).

## State and changes

- A row: its cells (text: a code point or a grapheme cluster; width: narrow, wide, wide tail, spacer head; an index into
    the row's own table of attributes = style + hyperlink), its wrap flag, an identity it keeps while it moves, the
  version
  its content last changed. A row needs nothing else: it is a unit as it is, and its memory is bounded by its width.
- A frame: size, which buffer shows, cursor (place, visible, shape, blink), the modes input encoding needs (cursor and
  keypad application modes, backarrow, alt sends ESC, bracketed paste, focus, mouse events and format, kitty flags,
  modifyOtherKeys, alternate scroll, shift taken with clicks, paste events) and display modes (reverse video,
  synchronized output), a cell's pixels, the pointer shape (OSC 22), what the cursor writes (OSC 133: output, input, a
  prompt) and how a click in the prompt moves it, the versions of each buffer's layout (its rows and its kitty graphics
  placements as (id, version)), of the meta (title, icon name, working directory URL, colors a program set, its drop
  target) and of the status (Announcements), and the position ranges of two logs: scrollback rows and events.
- Cells carry their semantic content (output, input, prompt) and protection (DECSCA, SPA) with their style; rows carry
  their prompt mark (where a prompt starts or goes on, OSC 133).
- Every call that changes something stamps what it changed with the next version. `changes(v)` is the frame and every
    layout, row, placement, meta and status unit newer than `v` (tests check: exactly what differs from the state at
  `v`). A
  replica stores units as they come and shows a frame only when it holds every unit the frame references at exactly
  that version, so it never shows a mix of rows from different moments (per-unit "newest wins" alone would). From a
  change set whose base is at or before what it shows, it reaches the terminal's state; when the base is ahead of it,
  it keeps what it shows.
- Scrollback is a low-priority append-only series by position (rows leaving the top of the primary screen; a resize's
  rewrap starts a new run of positions). Lines a flood scrolls through between two reads never reach the screen state:
  a change set after a flood is one screen of rows, not one per line.
- The scrollback is stored as the wire carries rows (`src/scrollback.rs`), compressed: the newest rows (up to one
  screen) as they are, older ones encoded a screen at a time (never row by row during a flood) into blocks of up to
  16 KiB (a memory page's size; a row never crosses blocks, and a row longer than that has a block of its own). A
  full block is compressed with zstd at level 1. The scrollback is read rarely, and a read decompresses only the block
  it is in; the last two blocks read stay decompressed. Clones share the full blocks. The budget bounds what the
  blocks' rows take decoded (each its full-width line: cells, attributes, clusters), as Ghostty's bounds its
  uncompressed pages, and a block closes once its rows take an eighth of the budget decoded; past the budget the oldest
  block goes whole (as Ghostty prunes whole pages). Counted compressed, a budget held orders of magnitude more rows
  than it could decode (blank rows compress to a few bytes per block), and a resize, which decodes them all, ran out
  of memory. Reading rows back decodes them (`scrollback(from)` skips to its position by the rows' lengths). A resize
  decompresses, rewraps and encodes every row: at most the budget's worth, twice while rewrapping. Feeding 300,000
  rows of 90 bytes at 120 columns (release, best of 15) takes the same 55 to 56 ms counted either way. No codec is kept between
  blocks: one is made for a block and dropped after (a context takes some 200 KB once used; making one costs well
  under a block's compression), so an idle terminal holds none.
- The scrollback's heap (a terminal keeping it all, less one keeping none), per 10,000 rows: rows as cells (the
  first version) `seq` 8.3 MB, `yes` 10.9, the source file 10.9, the JSON 11.2; encoded rows in chunks 0.25, 0.48,
  0.95, 1.73 MB; compressed blocks 0.019, 0.072, 0.39, 0.78 MB (13x, 6.6x, 2.4x and 2.2x less than encoded; the
  newest screen of rows as cells and up to a screen of lines kept for reuse are in each). Reading every row back
  (medians of 9), encoded then compressed: `seq` 7.1 to 7.7 ms (39,007 rows), the JSON 2.0 to 2.3 ms (1,454 long
  rows); 200 reads of 40 rows from random places: `seq` 4.3 to 6.4 ms, the source 6.1 to 10.7 ms, the JSON 11.6 to
  17.9 ms (one block decompressed for each place not in the last two read). Over the corpus (839 recordings, 119
  with a scrollback, 5,380 rows: mostly TUIs) nothing changes.
- Not replicated (they change how later bytes are drawn, not what shows): pen, scroll region, tab stops, charsets, saved
  cursors, pending wrap. Synchronized output (2026) is state: a sender should not publish while it is set.
- Version 1 is a new terminal (every unit stamped); a replica at 0 holds nothing.

## Announcements: events and status

What a program announces apart from its screen (`src/notes.rs`), read by the terminal and by a `Scanner` with the same
code (the terminal hands each control, escape, CSI and OSC sequence to its notes first).

- Events, each once, in the event log: `Bell` (BEL), `Notify` (OSC 9 when not one of ConEmu's commands, OSC 777
  notify), `Copy` (a clipboard written: OSC 52, iTerm2's `1337;Copy=:`, kitty's OSC 5522 write, at most 8 MiB with
  its aliases' copies, a larger kitty write failing with EFBIG; its contents by MIME
  type as blobs, `Term::blob`), `Paste` (a clipboard asked for: OSC 52 `?`, OSC 5522 read; the viewer answers with
    `answer`, or not), `Step` (a shell's step through a command, OSC 133 A/N/P/B/I/C/D and ConEmu's 9;12), `Resize` (a
  size
  asked for, `CSI 8 ; rows ; cols t`).
- Read and dropped on purpose, as Ghostty (app and library) drops them: kitty's notifications (OSC 99), text sizing
  (OSC 66), OSC 3008 contexts, ConEmu's 9;1 9;2 9;3 9;5 9;6 9;7 9;8 9;10 9;11. Not to be added without Ghostty.
- The status (`Status`): the progress the program reports (OSC 9;4) and its status records (OSC 7501, one per id; a
  report replaces its record, `clear` removes it and those beneath it, a new prompt or the program's exit ends working
  and blocked ones; at most `STATUS`, the longest unchanged going first). RIS clears them. Next to them, what the host
  keeps: whether the program reads a password, and the bell as pane state (the spec: set when it rings, cleared on a
  visit, never sent again once visited): `bell` counts the BELs since the last `visit` (each one is an `Event::Bell` in
  the log too), a visit sets it to 0 in a new status version, and as the status is newest-wins a receiver that missed
  the bells gets 0 (`bells_count_until_a_visit`). It is a unit of its own (`Unit::Status`), not part of the meta:
  shown on its own (`Replica::status()`: the newest held), drawn by its own call (`Status::render`).
- A pane whose screen does not take every byte (a hidden one that floods): a `Scanner` reads every byte of its output
  (`scan`: notes in order, the status last when it changed; `exit` when the program ends), the terminal takes them with
  `note` (an event appended at the log's next position, its blobs kept; the status set) and takes the screen's bytes
  with `draw` (screen and meta: nothing logged, the status left as the notes set it; replies as `feed` gives them). A
  terminal is either fed (`feed`) or drawn with notes (`draw` + `note`), never both. Fed the same bytes either way, it
  holds the same screen, events, blobs and status (`scanning_announces_what_feeding_does`, every fixture and with
  `CORPUS=<dir>` every stream of the replay corpus).
- Why the status is apart from frames: a replica shows only states the terminal had. A scanner's status may be newer
  than the screen beside it (bytes the screen has not taken yet, or never will), so pairing them in a frame would show
  a screen and a status from different moments as one state. A frame names the status version only for delivery: a
  replica shows a frame once it holds a status at least that new (else a status lost at or below the version it
  acknowledges would never be sent again); what it shows next to the frame is the newest status it holds, itself a
  status the terminal had. The title and working directory stay in the meta: a hidden pane's update when its screen's
  bytes do.

## Widths

- Widths are decided once, here, and travel in the state: every cell says whether it is narrow, the first or second
  cell of a wide character, or the spacer a wide character that did not fit left at a row's end. A receiver never
  computes a width from text, so it cannot disagree with this side (a client that re-derives widths from bytes can).
- The table is Ghostty's (`src/unicode.bin`: uucode ea621497, Unicode 18.0.0) with Ghostty's grapheme clustering (mode
  2027, on by default): ZWJ sequences, regional indicator pairs, skin tone modifiers, combining marks, VS16 making a
  character with an emoji variation wide and VS15 narrow, Hangul. `fixtures/wide.json` holds 28 edge cases (a wide
  character at the last column with and without a pending wrap or autowrap, in insert mode; overwriting either half;
  ICH, DCH, ECH and EL through a wide character; clusters cut across writes; clustering off; resize both ways with wide
  characters and clusters; IL/DL in a scroll region) played into Ghostty (through herdr, `fixtures/ghostty.py`); the
  rows' text and the cursor match.
- Without clustering every code point takes its own width and zero-width ones join the cell before them. With
  `Profile::wcwidth` (both mosh profiles) widths are a C library's wcwidth as a stock mosh server's: Ghostty's table but
  a regional indicator takes one cell (glibc 2.41 gives 1; Ghostty 2), and a variation selector joins any character
  (Ghostty drops it after one it does not vary). A cluster holds at most 32 code points (Unicode's stream-safe bound
  is 30 non-starters; the longest emoji sequences are far shorter): more that would join it are dropped, so a flood of
  combining marks costs constant time each. XTGETTCAP answers each capability once per request however often it is
  named.
- Rendering into a terminal that computes widths itself: a target says whether it clusters and whether its widths are
  wcwidth's. For one that does not cluster, a cell whose code points the target lays out differently is degraded: two
  narrow ones in a wide cell (a flag, for a wcwidth target) become two narrow cells; otherwise its first code point when
  that has the cell's width and is not a regional indicator (half of a flag is never sent), else U+FFFD or the
  full-width U+FF1F. The renderer's model of the receiver reads as the target does.
  For one that does, a character the receiver would join to the one before it (a state made with clustering off) is
  printed with clustering off. A target cannot say which Unicode version its own table has: characters newer than it
  knows may still disagree (as with any terminal).

## Renderer

- `render(a, b, target, config)`: the bytes that turn a terminal showing `a` (None: a new terminal) into one showing
  `degrade(b, target)`. It drives a model of the receiver (a `Term` restored from `a`) and feeds it every byte it emits,
  so each choice is made on the receiver's exact state. Assumes and leaves the receiver's unreplicated state as a new
  terminal has it. The emitted sequences are listed in `src/render.rs`.
- `Event::render(replica)`: an event as a receiving terminal is told it (a bell, a notification as OSC 777, a clipboard
  written as OSC 52 with its text once the replica holds the bytes; a prompt's steps show in frames already, clipboard
  reads and size requests are the viewer's to answer).
- Text from a program or a host in any string `render` emits (titles, icon name, folder, link ids and URIs,
  notifications, status record ids) loses its C0 and C1 controls and DEL (`osc_text`), and an OSC 52 selection is one
  of xterm's (`selection`, else `c`): nothing a host sends can end such a string and start a sequence of its own in
  the terminal that reads it. The CLI viewer tells a host's events the same way.
- `Status::render(a, b, target)`: the same for the status (progress and status records), apart from frames. A frame's
  prompt marks (OSC 133) end a receiver's working and blocked records as a new prompt would: after frame bytes holding
  `OSC 133`, render the status from None (everything again).
- A target is data: colors it shows (16, 256, direct), style flags, underline kinds and color, hyperlinks, an alternate
  screen, title/icon/working directory/palette, cursor shape, which modes, SGR-pixels mouse, spacer heads, title length,
  and the optional shortcuts (scroll region + SU/SD, ECH, REP). States are degraded to what a target shows (direct
  colors to the nearest 256-color entry, ...); shortcuts a target lacks are never chosen.
- `Target::MOSH`: a stock mosh client (helper/protocol/ssp/spec.md 8.7, release 1.4.0), wcwidth widths. A server serving one
  reads program output with `Profile::MOSH_SERVER` (a stock server keeps every code point: nothing then needs degrading)
  and answers with `Answers::MOSH`. `Profile::MOSH` is the parse side of a client of a stock mosh server.
- Cost: `degrade` copies only what a target changes (a state degraded before, or one with nothing the target lacks, is
  borrowed as it is inside `render`); `render` sends nothing for a state the receiver shows already, leaves alone rows
  and buffers that show as they should (cells compared as words when the rows' tables agree), erases a row's end only
  when something is there, and moves the cursor with the fewest bytes (CR, LF where it does not scroll, CR LF, CUF, CHA,
  VPA or CUP; a few plain characters shown already are printed again where that is shorter). Scrolling output to a
  stock mosh client (`n0-N` lines at 120x40): about 9 B a row, as a stock server sends it (benchmarks below).

## Kitty graphics

- As the app's terminal (Vendor/Term KittyGraphics.swift, KittyCommand.swift) and upstream Ghostty (graphics_*.zig) do:
  APC `G` (SOS and PM strings read as APC, as Ghostty does); query (`a=q`), transmit (`t`), transmit and display
  (`T`), display (`p`), delete (`d` with `a i n c p q x y z r f`; uppercase removes images left unused); direct
  transmission in chunks (`m=1`); RGB (`f=24`), RGBA (`f=32`), PNG (`f=100`), zlib (`o=z`); image ids, numbers (`I`),
  implicit ids, placement ids; crop (`x y w h`), cell offset (`X Y`), columns and rows (`c r`), z, `C=1`; relative
  placements (`P Q H V`, 8 deep); virtual placements (`U=1`, shown by unicode placeholder cells); quiet modes;
  Ghostty's replies word for word (with `Answers::GHOSTTY`; a stock mosh viewer's answers have none). Off by default
  (`Config::images` 0, as the app's setting); `Config::IMAGES` is a 64 MiB convenience budget, and callers can choose
  any limit; a chunked transmission past it is refused as its chunks arrive (ENOMEM), and a delete by id range visits
  only the images held in it. `Term::set_images`
  turns them on or off while the terminal runs (the host's, for a pane whether any of its viewers takes images): off,
  an APC `G` string is skipped as an unknown APC string is (nothing decoded, read, kept or answered, the cursor where it
  was; nothing allocated that grows with it), and the images held go.
- Bytes: a payload's base64 is decoded as the string comes in, once. An image is kept as the program sent it (a PNG
  stays a PNG, zlib data stays zlib: smallest to send, and sent on unchanged to another kitty terminal) and named by
  its SHA-256. Bytes are held once however many images of either screen name them.
- What is read of an image: only its size, for its geometry. A PNG's width and height from its header (IHDR's, at
  their fixed place; a compressed PNG's from its first 24 bytes inflated, through at most 64 deflate blocks), raw RGB
  and RGBA's as the command states
  it (`s`, `v`). Nothing else is looked at: no PNG signature, chunks or CRCs, no zlib data inflated to check its size,
  no length checked against the size. Whether an image shows or is dropped is the viewer's to decide (an app that has
  images off drops them all), and what is not read costs neither time nor memory. So an image is taken (`OK`) unless
  its size cannot be read (a PNG shorter than its header: "EINVAL: invalid data"; a compressed one whose first bytes do
  not inflate: "EINVAL: decompression failed"; no `s` or `v`: "EINVAL: dimensions required") or is past the limits;
  where upstream refuses an image for its content (a PNG that does not decode, zlib data that does not inflate whole,
  raw data of another length), this crate takes it.
- Limits: upstream's side of 10000 pixels, 400 MiB of image data and 65 MiB of payload text per command. Each screen
  counts images against `Config::images` (`Term::set_images`): RGB uses 3 bytes per pixel, RGBA uses 4, and an opaque
  PNG conservatively uses 4 because its decoded channel count is not read. Original binary length counts when larger.
  The current collection bounds are 1024 images and 1024 placements per screen. Eviction follows Ghostty: transient images
  first, then those no placement shows, then the oldest; an image that cannot fit is refused (`ENOMEM`).
  Reducing a running terminal's nonzero quota immediately evicts from both buffers with the same policy.
- State: a placement is a unit (`Unit::Placement`, about 60 bytes): an identity it keeps while replaced in place, a
  version, its image (the program's id, hash, format, zlib, size in pixels, length), the program's placement id (or
  Ghostty's own number when it gave none), where it is, cell offset, crop, columns and rows, z. Where: on a row of its
  screen (`At::Cell`, by the row's identity: it moves with the row, so scrolling changes no placement unit), on a
  scrollback row once its row scrolled off the top (`At::History`, by position: the part still on the screen shows),
  virtual (`At::Virtual`), or relative to another placement (`At::Parent`). A buffer's layout lists its placements as
  (id, version); a replica shows a frame only when it holds them all, as rows.
- What screen operations do to placements (Ghostty's pins; each checked against libghostty-vt): a full-screen scroll
  carries them with their rows (into the scrollback; where none is kept, those on the row leaving go to the new top row,
  at column 0 after a line feed, at their column after SU); a scroll inside margins moves those wholly inside, clipped
  at the margins (crop and rows cut; gone when nothing is left), and leaves the others; insert and delete lines and a
  full-screen SD leave them where they are; ED 2 removes those shown and every image left unused; ED 22 first scrolls
  the rows up to the last with text into the scrollback (placements with them); ED 3 brings those in the scrollback to
  the top left; a resize tracks them as it tracks the cursor (rewrapped; the alternate screen's rows cut off at its top
  take theirs to its top left); RIS removes all; each screen has its own images.
- The bytes as a stream (for a protocol, protocol/sync): placements name images by hash and length;
  `Term::blob(hash)` gives the bytes (an `Arc`: a sender can go on sending after the terminal dropped them). A receiver
  hands bytes to `Replica::put(bytes)`, which names them by their own SHA-256 (so bytes can only show where they
    belong) and keeps them while any placement or event it holds names them, and unnamed ones up to 64 MiB (oldest out
  first:
  bytes may come before their placement, and programs place an image again after deleting it); `Replica::missing()`
  lists the hashes placements of the shown and newer states name that it lacks. A snapshot carries the bytes it has
  (`Snapshot::images`); until they come, a placement shows without its image (a placeholder, the receiver's choice).
  For the protocol: an image's bytes as a stream keyed by hash, below control and screens, once per viewer. A
  clipboard event's bytes are blobs the same way (one store for every payload).
- Drawing: `Snapshot::at` (a placement's first cell: column, and row from the screen's top, negative above it; relative
  ones resolved), `Placement::cells`, `pixels` and `drawn` (Ghostty's geometry for the frame's cell size: the host's, so
  an image covers the cells the host's cursor moved past), in z order, then image id (Ghostty's renderer order).
- Render and degrade: `Target::graphics` (`FULL` yes, `MOSH` no). With graphics, a receiver is sent each image it lacks
  (`a=t`, base64 in chunks of 4096 characters), each image whose placements differ has them made again at their cells
  (`a=p`, `C=1`), and images it no longer shows are deleted (`a=d,d=I`); placements whose bytes are not there yet are
  not sent; one begun above the screen is sent cut at its top (`Snapshot::shown`: placements as a terminal sent this
  state holds them). Without graphics, each placement's first row on the screen shows `[image WxH]` (`[image]`, a shade
  where narrower) where those cells are all empty (never over the program's text), and unicode placeholder cells are
  erased.

## Wire

- `Unit::encode(&self, out: &mut Vec<u8>)` appends a unit's bytes; `Unit::decode(bytes) -> Option<(Unit, usize)>` reads
  the unit at the start of `bytes` and the bytes it took, `None` for anything that is not one (cut short, malformed;
  never a panic). A unit is read on its own (a row needs no other unit) and delimits itself, so a protocol packs units
  into datagrams as it likes. Every unit of every recorded stream decodes to itself (`src/wire.test.rs`).
- Numbers are LEB128 varints. A row: its width, (cells written << 1 | wrapped) (past the last written cell, cells are
  empty with default attributes), the written cells' text (UTF-8, with markers for an erased cell, a cluster, a wide
  character, a spacer), its attributes as a table (each distinct one once: a byte with the colors' kinds and whether
  flags and a link follow, then those) and the runs of cells using each. A layout: runs of consecutive ids and runs of
  equal versions, then its placements (each id from the one before, its version back from the layout's). A frame: the
  layouts', the meta's and the status's versions as distances back from its own, a cell's pixels. A status: the
  progress (state and percentage bytes), then each record, whether it reads a password (a byte), the bell count. Unit
  kinds: 0 frame, 1 layout, 2 row, 3 meta, 4 scrollback row, 5 event, 6 placement, 7 status. A placement: identity, version,
  the image's id, its hash (32 bytes), a byte (format, zlib, internal id, kind of place), size, length, placement id,
  the place (row identity or scrollback position and column; parent identity and offsets), offset, crop, columns and
  rows, z (signed numbers zigzagged).
- Chosen by measuring, on recordings of programs in ordinary use (`fixtures/apps/`: codex, claude and pi against fake
  model APIs, batcat with Dispatch's theme, nano, vim with Dispatch's colorscheme, micro, mc), other ways to carry the
  same lines:
  - one table of attributes for the session, rows referring to its entries: 3-15% fewer bytes in change sets (5-24%
    with the next point and each datagram compressed), but 5-19% of change sets add entries, so their rows would depend
    on another unit;
  - a blank cell taking the foreground of the cell before it, so that runs merge: 1-10% fewer bytes (1% more for one
    program), for a different state;
  - backgrounds as rectangles over rows, or a row's backgrounds as "the same as row k": within 6% of a row's own runs
    either way (smaller for vim and micro, larger for mc), and the rectangles change in 15-52% of a TUI's change sets,
    holding every row they cover; foreground and background as separate runs: 2-6% more for most programs;
  - layouts as runs: 30-90% smaller than ids and versions one by one (layouts are 5-40% of a change set's bytes).
- Compressing each datagram on its own is the protocol's to do and the largest saving measured (deflate, zlib level 9,
  units packed in order up to 1200 bytes): change sets of these programs to 21-59% of their bytes, a whole screen in 1-2
  datagrams instead of 2-7; no unit depends on another for it (a datagram is lost whole anyway). With the rows the
  receiver acknowledged as a preset dictionary: 13-54%, but then a datagram depends on acknowledgements. A dictionary
  trained on other programs' units gained at most 5% on content it had not seen (and lost on plain command output).

`cargo bench --offline --bench wire` (x86-64, pinned to one idle core; 9 runs, medians; every unit decoded checked
equal to the one encoded): after every piece, the change set since the previous piece and the shown screen for a new
receiver (frame, layout, meta, rows).

| program | change set, estimate (median / max) | encoded         | shown screen encoded (median) | encode, decode per change set | per screen    |
| ------- | ----------------------------------- | --------------- | ----------------------------- | ----------------------------- | ------------- |
| codex   | 233 / 1,805 B                       | 141 / 1,188 B   | 1,649 B                       | 1.3, 1.6 us                   | 7.8, 16.9 us  |
| claude  | 182 / 3,482 B                       | 116 / 2,688 B   | 2,473 B                       | 2.5, 8.2 us                   | 8.4, 23.8 us  |
| pi      | 317 / 1,978 B                       | 211 / 1,692 B   | 4,646 B                       | 2.0, 4.6 us                   | 9.3, 42.2 us  |
| batcat  | 1,647 / 3,576 B                     | 660 / 1,489 B   | 3,114 B                       | 3.6, 9.8 us                   | 11.8, 43.8 us |
| nano    | 398 / 4,572 B                       | 226 / 2,364 B   | 2,662 B                       | 2.6, 6.2 us                   | 7.5, 24.5 us  |
| vim     | 2,387 / 6,335 B                     | 1,439 / 5,562 B | 7,194 B                       | 7.4, 14.7 us                  | 29.2, 68.0 us |
| micro   | 407 / 8,643 B                       | 311 / 5,787 B   | 5,944 B                       | 3.5, 14.1 us                  | 14.8, 68.8 us |
| mc      | 795 / 11,242 B                      | 497 / 6,948 B   | 6,623 B                       | 4.3, 12.7 us                  | 13.3, 52.2 us |

## Validation

- Kitty graphics against upstream Ghostty (libghostty-vt's placements and images through its C API, its replies through
  its write_pty effect; PNG decoded for it by the system's libpng): `fixtures/kitty.expected` is its transcript (after
  each piece that changed placements or wrote a reply: the replies and every placement's ids, place on the screen,
  virtual, z, offset, crop, columns and rows, cells, pixels, source drawn, image size) of `fixtures/kitty.stream` (43
  cases around real images: the app's icon, the payloads Ghostty's tests keep; every action and delete kind, chunking,
  formats, zlib, errors, quiet modes, numbers, replacing, relative and virtual placements, eviction, scrolls in and out
  of margins, IL/DL, SU/SD, ED 2/3/22, alternate screens, resizes), of `fixtures/apps/pi-image.stream` (Pi 0.84.2
  showing two PNGs its read tool read, then a resize: chunked `a=T`, `C=1`, `c`/`r`, deletes by id, an id sent again,
  the same bytes under another id) and of claude.stream's probe, with upstream's refusals of an image for its content
  read as `OK` (the tool's `effects::replies`: this crate does not look inside images); this crate's transcript is the
  same (`graphics::tests`). The tool also compares, after every piece of every fixture and of the corpus, the placements
  (pixels too: this crate's bytes decoded by the same libpng and zlib) and kitty replies: no difference. It found a
  bug here, fixed: ED 22 left the cursor where it was (upstream moves it up with the rows it scrolled away, home when
  its row went).
  - kitty.stream's and pi's commands shuffled, cut short, with a byte changed, and commands of random keys and values,
    into terminals of random sizes and image limits resized at random: nothing panics, every placement's bytes are
    held, and a new terminal fed the render of each state and a replica given its units and bytes both show it;
  - the switch: off, a terminal does what one without image support does (the same replies and state) and allocates
    nothing that grows with an image's payload; on again, what one with support does (`images_switch_off_then_on`);
  - the bytes: zlib streams Python's zlib made (stored, fixed, dynamic, several blocks) give the start of what was
    compressed, as many bytes as asked for; a PNG's size is its header's eight bytes, whatever else it holds.
    Shared SHA-256 tests live in messages: FIPS digests, native AVX2 batches, x86 SHA-NI and ARM SHA2 under QEMU,
    all equal to portable rounds. Term has no separate digest implementation.
- Ghostty: `fixtures/cases.stream` (the helper's `screen.fixtures/herdr.json`: 57 cases played into Ghostty through
  herdr), `fixtures/wide.stream` (28 wide character and cluster cases) and `fixtures/resize.stream` (15 resize cases) —
  rows and cursor equal.
- Upstream Ghostty (`ghostty/`, libghostty-vt's C API; helper/verify.md has the commands): after every piece, every
  cell (text, width or spacer kind, colors, renditions, underline, hyperlink, protection, semantic content), row wrap
  flags and prompt marks, cursor and visibility and whether it is at a prompt, modes (1 5 25 66 67 1004 1007 1035 1036
    2004 2026 5522), kitty flags, pointer shape, title, working directory, colors (default ones and the palette),
  progress,
  status records, the scrollback's length and its newest rows (text, wrap flag; neither side limits the scrollback
  there), kitty graphics placements, every reply, and what the program made happen (bells, notifications, a prompt's
  steps, clipboards written and asked for, sizes asked for; libghostty-vt's effects).
  - `fixtures/parity.py` writes `parity.stream`: 87 cases of what upstream does that the app's port did not (semantic
    prompts, replies, colors and X11 names, kitty's color protocol, protected cells, DECALN, DECSTR, left and right
    margins, reverse wrap, DECCOLM, the status line, pointer shapes, progress, status records, clipboards, drag and
    drop, input modes); `fixtures/parity.expected` is libghostty-vt's transcript of them (the tool's `parity` mode),
    and this crate's is the same (`term::tests`): all 264 pieces agree.
  - Key encoding: every key this crate names (the character keys of a US layout and two others, every named key), with
    every set of modifiers and locks, each action, with and without text, in random modes and kitty flags, against
    libghostty-vt's key encoder (the tool's `keys` mode): all 190,848 events agree, but for two platform rules (this
    crate follows Ghostty on macOS, the library here was built for Linux: super with a character, alt's ESC before the
    unshifted character).
  - Fixtures and cases agree except one place where the app's port is kept: a cursor waiting to wrap after a resize
    that leaves it off the last column (upstream moves it past its cell, the port and herdr's Ghostty keep the pending
    wrap: `abcdefghij` at 10x3, then 20x3, then `X`).
  - Over the whole corpus (839 streams, 204,226 pieces): before this round 11,337 pieces differed (titles of 256 bytes
    or more, 11,039 pieces; `ED 2` at a shell prompt, 298 pieces of two streams), and 15,578 once the comparison also
    covered progress (405), status records (4,508) and every reply (43); now none differs.
  - It found these bugs here, all fixed with regression cases: a resize of rows alone rewrapped lines; growing rows
    pulled the scrollback back with the cursor above the bottom row, and also dropped scrollback rows then; the
    scrollback and the screen were rewrapped apart, cutting a line that crossed between them in two; the saved cursor
    was not carried through a rewrap; CHA, HPA, VPA, HPR and VPR ignored origin mode's scroll region. The rewrap now
    follows upstream's page list (one list, the cursor and the saved cursor tracked, the rows below the cursor kept).
- The app's terminal (Vendor/Term, built on Linux, `ghostty/swift/`): after each of the benchmark's runs over the seven
  recorded streams, both scrollback settings, the shown screen is the same (each row's text and wrap flag, the cursor).
- Recorded streams (`fixtures/*.stream`, `fixtures/corpus.py`, `fixtures/PROVENANCE.md`): an agent TUI (codex), another
  (claude: alternate screen, mouse, hyperlinks, notifications), `seq 1 200000` (first 256 KiB), `yes` through tmux's
  renderer (scroll region, tab stops, resizes), a shell over ssh (OSC 52, prompts); and two with long lines run in a pty
  (`fixtures/pty.py`): a source file and minified JSON.
  - feeding them cut anywhere (random pieces, byte by byte) gives the same state and replies as fed whole;
  - the replies equal what the app's terminal sent in the recordings (CPR, DA1, OSC 10/11, kitty `?u`, XTVERSION,
    DECRQM, `CSI 16 t`); the codex recording's app terminal was one column narrower than its pty (its cursor report
    says so), the test plays it so;
  - the keys, pastes, focus and mouse reports in the recordings are what `input` encodes for the modes of that moment;
  - the replica never shows a state the terminal did not have (units dropped, duplicated, reordered, held back; bases
    behind, at and ahead of it) and reaches the last state from a whole change set;
  - `render` round trips: a new terminal shows each state; any state of a stream turns into any other; for a lesser
    target and for `Target::MOSH`, the receiver shows exactly the degraded state;
  - resizes to random sizes in between keep every line of the scrollback and screen (rewrapped, not lost);
  - a scrollback with a small budget is the newest part of an unbounded one (same positions and rows) and keeps its
    blocks within the budget, counted compressed (`seq`'s rows kept in half of what all take are more than three times
    that budget encoded); rows pushed, cleared, taken and read back from any position, across blocks, are the rows
    pushed; rows longer than a block each have one of their own, and no other block passes a block's size
    (`src/scrollback.test.rs`);
  - a receiver that shows a state already is sent nothing, and a degraded state needs no more degrading;
  - the answers follow the viewer: the app's get Ghostty's, colors only once given; a stock mosh client's get a stock
    server's set only.
- Mosh: a program's joined emoji, flag, VS16 and VS15 characters, skin-tone modifier and combining accent reach a stock
  mosh client as a stock server sends them (every code point, in order; observed with stock 1.4.0); a flag is never
  sent half; host bytes from a stock server put the cursor where its frame generator counts it (a full bottom row and
  one BS; a later frame reaching that row with backspaces; a wide character narrowing left in the last column).
- `oracle/` (a separate package: this crate and an independent reference screen, `oracle/src/reference.rs`, kept
  from the earlier helper's capture screen at Git 57d58c2a, which never calls this crate) compares, after every piece
  of every stream given, the lines both draw (text one byte per cell, the row they start on).
  Over every pty and herdr `terminal.frame` stream in the earlier corpus (839 streams, 204,226 pieces): 102 pieces of
  19 streams differ, from two bugs of that reference: it keeps a DCS/OSC string open when ESC is not followed by `\` (Ghostty ends the string:
    a tmux control session killed mid-DCS), and its insert/delete-line scrolls keep rows' wrap flags (Ghostty clears
  them).
  It also pulls the scrollback back whenever rows grow (Ghostty: only with the cursor on the bottom row).
- The tests also pass built for aarch64 (run under qemu): the vector code there is NEON, SHA-256 the SHA2 instructions.

## Benchmarks

`cargo bench --offline --bench bench` (x86-64, pinned to one idle core; 9 runs, medians; every run's whole state,
scrollback and replies checked equal to the first run's), with the default 50 MB scrollback (every row of these streams
kept, encoded). `source` and `json` are commands with long lines run in a pty (`fixtures/pty.py`).

| stream | bytes   | parse + apply | changes since previous piece | change set per piece (median / max) | rendered per piece vs whole redraw (median) |
| ------ | ------- | ------------- | ---------------------------- | ----------------------------------- | ------------------------------------------- |
| codex  | 50,080  | 154.2 MB/s    | 0.9 us                       | 198 / 2,187 B                       | 14 B vs 1,785 B                             |
| claude | 139,741 | 143.1 MB/s    | 5.4 us                       | 296 / 2,242 B                       | 62 B vs 3,863 B                             |
| seq    | 262,144 | 48.3 MB/s     | 0.5 us                       | 416 / 1,143 B                       | 72 B vs 161 B                               |
| yes    | 262,144 | 155.4 MB/s    | 2.8 us                       | 1,973 / 2,324 B                     | 8 B vs 1,216 B                              |
| shell  | 10,275  | 100.7 MB/s    | 5.4 us                       | 272 / 2,145 B                       | 1 B vs 1,141 B                              |
| source | 185,021 | 207.8 MB/s    | 1.6 us                       | 439 / 3,441 B                       | 170 B vs 1,923 B                            |
| json   | 179,172 | 434.0 MB/s    | 1.5 us                       | 5,044 / 6,582 B                     | 4,206 B vs 4,852 B                          |

These are after Ghostty's remaining terminal features came in (semantic prompts, margins, protected cells, the
status, clipboards, drag and drop, the scanner); before them: codex 157.8, claude 148.5, seq 49.9, yes 161.1, shell
117.1, source 210.7, json 457.6 MB/s. Shell (prompts marked, a shell's steps logged) pays the most.

- Change set sizes are an estimate in a plain encoding (varints, a row's text, 16 bytes per attribute run; trailing
  empty cells not sent), before compression: the spec's budget is 1200 bytes per datagram. A row unit is at most ~500 B
  here; a change set after a whole-screen change exceeds one datagram and is split across several (a protocol concern).
  Encoded (Wire), the median change set is 7-60% smaller than this estimate.
- Vector code (`src/vector.rs`; SSE2 on x86-64 and NEON on aarch64, both always present, so nothing is detected at run
    time): where a run of printable ASCII or of text ends, whether the cells about to be written hold a wide character
  or a
  cluster, ASCII bytes written into cells, empty cells at a row's end; each checked against its plain loop on every
  input (`src/vector.test.rs`). At Dispatch's release setting (`opt-level = "s"`) the compiler vectorizes none of these
  loops itself (not even a byte sum), and inlines little: small functions the time goes through are marked `#[inline]`
  and the rarely taken rest of them kept apart.

Against upstream Ghostty (libghostty-vt b58ef1d, ReleaseFast; `ghostty/` with `bench`, helper/verify.md) and the app's
terminal (Vendor/Term built with `swiftc -O -wmo` on Linux, `ghostty/swift/`): the same streams fed to all three, bytes
in to state applied, CPU time medians of 9 runs taking turns on one idle core (both of its hardware threads), each run's
end states checked equal. Each with a 50 MB scrollback (the app's setting: upstream's and the app's pages, this crate's
encoded rows), then none. This crate's speed over each, built at `opt-level = 3`, at `"s"`, and as Dispatch releases
(`"s"`, fat LTO, one codegen unit, `panic = "abort"`: helper/Cargo.toml):

| stream | over upstream: 3, 50 MB | 3, none | s, 50 MB | s, none | release, 50 MB | release, none |
| ------ | ----------------------- | ------- | -------- | ------- | -------------- | ------------- |
| codex  | 1.24x                   | 1.25x   | 1.08x    | 1.08x   | 1.16x          | 1.17x         |
| claude | 1.19x                   | 1.19x   | 1.08x    | 1.08x   | 1.15x          | 1.14x         |
| seq    | 3.29x                   | 1.24x   | 2.30x    | 1.23x   | 2.79x          | 1.31x         |
| yes    | 3.14x                   | 1.89x   | 2.47x    | 1.81x   | 2.88x          | 1.96x         |
| shell  | 2.27x                   | 2.23x   | 2.10x    | 2.07x   | 2.27x          | 2.25x         |
| source | 2.52x                   | 1.37x   | 2.11x    | 1.32x   | 2.36x          | 1.38x         |
| json   | 2.25x                   | 1.55x   | 1.80x    | 1.48x   | 1.92x          | 1.52x         |

The app's terminal (measured before Ghostty's remaining features came in here; not again since):

| stream | over the app's: 3, 50 MB | 3, none | s, 50 MB | s, none | release, 50 MB | release, none |
| ------ | ------------------------ | ------- | -------- | ------- | -------------- | ------------- |
| codex  | 4.27x                    | 4.26x   | 3.80x    | 3.78x   | 4.01x          | 3.98x         |
| claude | 2.45x                    | 2.41x   | 2.36x    | 2.37x   | 2.19x          | 2.18x         |
| seq    | 2.91x                    | 2.36x   | 2.22x    | 2.21x   | 2.36x          | 2.27x         |
| yes    | 2.73x                    | 2.26x   | 2.17x    | 2.10x   | 2.28x          | 2.14x         |
| shell  | 1.90x                    | 1.93x   | 1.80x    | 1.81x   | 1.94x          | 1.84x         |
| source | 2.14x                    | 2.18x   | 1.79x    | 2.01x   | 1.83x          | 2.03x         |
| json   | 2.00x                    | 2.37x   | 1.79x    | 2.34x   | 1.67x          | 2.35x         |

- At `opt-level = 3` on the x86-64 machine measured, upstream takes codex at 112 MB/s, this crate 139; the JSON without
  scrollback 672 and 1,042 MB/s. Before Ghostty's remaining features came in (same core, same tool): 11% slower on
  codex and claude at first; three costs perf found, fixed (an erase walked its cells for protection when nothing was
  protected; every CSI computed the cursor's origin-relative place; every call took the notes even when nothing was
  announced), leave 3-5%. The app's terminal was measured on Linux x86-64; the app runs it on Apple CPUs, which may
  rank it differently.
- Before this round (same tool, upstream keeping 10,000 lines and this crate 10,000 rows as cells; then none), at
  `"s"`: TUIs 0.85-0.90x, no scrollback 0.40-0.67x; at `opt-level = 3` no scrollback 0.72-0.92x for json, seq and
  source. What changed, profile first, each change kept when it measured faster: a row turning over clears its cells
  with memset and makes no temporary values (a blank row is its background color), and does nothing for a scrollback
  that keeps nothing; the vector loops above; small functions inlined; OSC strings and CSI parameters taken as runs;
  modes found by a table; rows that leave the screen encoded a screen at a time, rows without attributes and runs of
  ASCII by a short path, the empty end of a row found 16 cells at a time. Earlier: a whole CSI sequence taken at once,
  controls handled before scanning text, cells checked and written as two 32-bit words, attribute tables searched by a
  64-bit key with the pen's last index tried first, the row ring turned in place on a scroll.
- A resize rewraps the whole scrollback: one width change with 39,007 rows of `seq` takes 38 ms (39 ms with rows as
  cells), with 117,021 rows 85 ms (124 ms); a line of one row that fits stays as it is. At the app's 50 MB this crate
  holds 6-33x the rows Ghostty's pages hold, so a full scrollback takes that much longer to rewrap.
- The renderer (one character typed at a 120x40 shell prompt, for a stock mosh client; medians of 5 runs of 9 x 2000
  calls): `Term::snapshot` 23 -> 13 us, `degrade` 288 -> 23 us (of a state degraded already: 275 -> 24 us), `render`
  from the base to the next state 360 -> 32 us (to a degraded one 356 -> 29 us; to the base itself 374 -> 11 us), the
  model's restore 18 -> 13 us; the bytes for the character 4 -> 1.

The scanner (`Scanner` alone over the same streams, its events checked equal to what the terminal logged; the same
tool, core and builds):

| stream | scanner, 3  | s           | release     |
| ------ | ----------- | ----------- | ----------- |
| codex  | 378 MB/s    | 344 MB/s    | 361 MB/s    |
| claude | 423 MB/s    | 378 MB/s    | 401 MB/s    |
| seq    | 719 MB/s    | 695 MB/s    | 671 MB/s    |
| yes    | 3,483 MB/s  | 3,248 MB/s  | 3,520 MB/s  |
| shell  | 333 MB/s    | 324 MB/s    | 372 MB/s    |
| source | 2,547 MB/s  | 2,429 MB/s  | 2,539 MB/s  |
| json   | 17,416 MB/s | 16,786 MB/s | 16,750 MB/s |

500 panes flooding (a scanner each, the seven streams' output to each in turn, 4 KiB at a time): 1,588 MB/s in all at
`opt-level = 3`, 1,394 at `"s"`, 1,507 as released.

## Limits (against Ghostty / Vendor/Term)

Upstream Ghostty's terminal features this crate does not have:

- Kitty graphics animation (`a=f`, `a=a`, `a=c`: ignored without a reply, as a Ghostty without it; it needs pixels here,
  to compose frames, and a clock on the receiver).
- Checking an image's content (upstream decodes a PNG and inflates zlib data before it answers): on purpose, see Kitty
  graphics; such an image is taken here and the viewer decides.
- Kitty graphics media other than direct (`t=f`, `t=t`, `t=s`: answered "EINVAL: unsupported medium", as the app
  answers for remote sessions; this crate does no I/O).
- Kitty's glyph protocol (APC `25a1`).

Where it does as the app's port rather than upstream:

- Kitty graphics collections currently stop at 1024 images and placements per screen. Opaque PNGs count 4 bytes per
  pixel (or original bytes when larger); upstream counts the format its decoder produces, which can use fewer channels.

Read and kept nowhere, as in Ghostty (not to be added without it): OSC 1 (icon name), OSC 66 (text sizing),
OSC 99 (kitty notifications), OSC 3008 (contexts), OSC 5 and 105's special colors, ConEmu's OSC 9 commands but progress,
prompts and the working directory; title push and pop (`CSI 22 t`, `CSI 23 t`); tmux control mode (DCS 1000p: Ghostty's terminal hands it to
its embedder; here it is a host's business, helper/multiplexers); dragging out (OSC 72 offers are refused).

The renderer cannot tell a receiver three things no sequence sets alone: a pen that writes a prompt while no row of the
shown screen is marked (the cursor's row gets marked as a prompt start), a prompt's click way going back to none (it
stays until the receiver resets), an empty cell carrying a style other than its background (Ghostty writes one where a
wide character does not fit at a right margin; it is drawn as an erased cell).

Other:

- The working directory is the URL the program reported (Ghostty's app keeps the path when the host is this machine;
  its library, as this crate, the URL).
- The scrollback's budget counts compressed blocks (Ghostty and the app count pages), so the same 50 MB holds many
  times the rows (about 13x to 2x more than encoded ones) and a resize rewraps that many; rows waiting to be encoded
  (up to a screen) and lines kept for reuse (up to a screen) are outside it.
- `Answers::MOSH`'s DA1 and DA2 strings: a stock server's are not in helper/protocol/ssp/spec.md; DA1 claims a plain VT220,
  DA2 is Ghostty's. A black-box capture of a stock server's replies should replace them if they differ.

## Files

- `src/tables.py` writes `src/unicode.bin` (Ghostty's Unicode properties and grapheme break table) from
  `Vendor/Term/tables/inputs` (Ghostty 31bdcd5a with uucode ea621497 = Unicode 18.0.0 (Ghostty 1.4.0); oracle-tables.txt
  SHA-256 68017e81c64ee65e242d6e7542a984dc665c90fd2574ed2bd99f811bbad9dc9c), and from an upstream Ghostty checkout (b58ef1d) `src/keys.txt` (function keys as
  `input/function_keys.zig` builds them, kitty key codes, ctrl bytes, paste bytes), `src/x11.txt` (X11's color names,
  `terminal/res/rgb.txt`) and `src/terminfo.txt` (XTGETTCAP's answers from `terminfo/ghostty.zig`).
- `fixtures/parity.py` writes `parity.stream` (the cases of upstream behavior the app's port did not have); `ghostty/`
  (`parity` mode) writes `parity.expected` from libghostty-vt.
- `src/osc.test.rs` also uses parity.stream's original title inputs: OSC 0 and 2 produce identical whole snapshots;
  OSC 1 leaves the whole state unchanged, as upstream's stream handler does. No new byte-stream fixtures are needed.
- `fixtures/reports.py` writes `reports.stream` (title reports and all 32 XTCHECKSUM variants over the parity cases);
  `ghostty/` (`parity` mode with `GHOSTTY_REPORTS=1`) writes `reports.expected` from libghostty-vt.
- `fixtures/resize-wrap.py` writes `resize-wrap.stream`: upstream's live/saved cursor resize matrix over both buffers,
  repeated widening, then every original resize.stream input. `ghostty/` (`parity` mode) supplies its whole-state
  transcript. Pending wrap stays only at the new right edge; reflow tracks points on wide heads and tails alike.
  The original app-port expectations in resize.stream remain historical evidence; actual upstream is the resize contract.
- `fixtures/inactive.py` writes `inactive.stream` and, with `--recorded`, `inactive-recorded.stream`: 720 cases of
  modes 47/1047/1049 around the existing resize inputs. Both screens retain their live cursor independently of DECSC;
  live cursors retain trailing blanks during reflow, while saved and image pins clamp as Ghostty's page list does.
  `ghostty/` (`parity` mode) supplies the whole-state transcripts. RIS resets both live cursors.
- `fixtures/corpus.py` writes the streams from the replay corpus with the capture tool; `fixtures/cases.py` writes
  `cases.stream` from the earlier helper's `screen.fixtures/herdr.json` (beside its capture screen, not in this tree;
  SHA-256 0f68dba6...e9a2);
  `fixtures/ghostty.py` writes `wide.stream` and `resize.stream` from `wide.json` and `resize.json` with herdr 0.9.5
  (Ghostty's terminal); `fixtures/pty.py`
    writes `source.stream` (`cat` of the earlier helper's `helper/bin/src/capture.rs`, not in this tree, SHA-256
  99981dd7...08e7) and `json.stream`
  (`test/suites.json`
  compacted by Python's `json.dumps`, SHA-256 545a38a0...f11c) from those commands run in a 120x40 pty.
- `fixtures/apps/apps.py` writes `fixtures/apps/*.stream`: programs in ordinary use (opening, scrolling, searching,
  editing, switching panels; agents answering prompts, running a tool, asking permission), each run in a 120x40 pty by
  `fixtures/apps/record/` (this crate's terminal answers the program) in a world of its own with a fresh home;
  `fixtures/apps/apps.md` names each program's version, command and steps.
- `fixtures/kitty.py` writes `kitty.stream` (kitty graphics cases around the app's icon and Ghostty's test payloads,
  from
    a Ghostty checkout); `ghostty/` (`kitty` mode) writes `kitty.expected` from libghostty-vt; `fixtures/inflate.py`
  writes
  `inflate.stream` (Python's zlib on claude.stream's bytes); `fixtures/apps/images.py` is the fake model's side of
  `pi-image` (a prompt naming a PNG gets a call of Pi's read tool). PROVENANCE.md has their sources' hashes.
- `oracle/` compares with the helper's capture screen, `ghostty/` with upstream Ghostty (libghostty-vt; `bench`: the
  head-to-head benchmark and the scanner's speed; `keys`: key encoding against libghostty-vt's encoder;
  `ghostty/swift/Glue.swift` puts the app's terminal, Vendor/Term, behind a C ABI for it);
  `oracle/sweep.py` extracts every pty and herdr frame stream of the replay corpus for either (helper/verify.md).
