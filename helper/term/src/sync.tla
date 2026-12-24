-------------------------------- MODULE sync --------------------------------
(***************************************************************************)
(* The term crate's state as versioned units (src/sync.rs) and the stamping *)
(* rules it relies on (src/term.rs, src/screen.rs, src/resize.rs).          *)
(*                                                                         *)
(* Terminal (sender), one action per call (`feed`, `resize`): every unit a *)
(* call changes is stamped with the coming version s = version + 1; the    *)
(* version moves on when anything was stamped or the display changed.      *)
(*   Write    a row of the shown buffer changes (line_mut stamps it)       *)
(*   Shift    a row of the shown buffer leaves, a fresh row (new id) comes *)
(*            in anywhere in the buffer (scroll, IL, DL, SU, SD; `moved`)  *)
(*   Cursor   the display changes, nothing is stamped                      *)
(*   Switch   the alternate screen on or off; entering may erase it (1049) *)
(*   Meta     title / colors change (meta_version)                         *)
(*   Push     an entry is appended to a log (event; scrollback line); the  *)
(*            oldest goes past Limit                                       *)
(*   Clear    the log is cleared (ED 3, RIS)                               *)
(*   Resize   every row of both buffers gets a new id and the stamp        *)
(* A buffer's layout version is max(row versions, moved), as `layout()`.   *)
(*                                                                         *)
(* Units (`changes(since)`): the frame, layouts, rows and meta newer than  *)
(* `since`; log entries from a position (`scrollback(from)`, `events`).    *)
(* Network: any unit the terminal produced may arrive at any time, any    *)
(* number of times (loss, duplication, reordering, delay); once it calms,  *)
(* only the sender's change sets from the acknowledged version arrive, all *)
(* of their units, in the order sent.                                      *)
(*                                                                         *)
(* Replica: `Replica::apply` as written: frames newer than the one shown,  *)
(* layouts by (buffer, version), rows by (id, version), metas by version,  *)
(* log entries by position; the newest complete frame is shown; `collect` *)
(* drops what neither it nor a newer frame can use. The consumer of a log  *)
(* (the app) keeps a cursor: it delivers the entry at the cursor and skips *)
(* to the shown frame's floor when the terminal no longer holds the gap.   *)
(*                                                                         *)
(* Abstractions: a row's content is one value of Contents; the display is  *)
(* (alt, cursor); the meta is one value; the two logs share one Log model  *)
(* (both are `Log<T>`, handled alike by the replica); a resize keeps each  *)
(* row's content (rewrapping is the content's business, not the sync's). *)
(* Kitty graphics placements are units a layout lists by (id, version)    *)
(* exactly like rows (fresh identities, stamped when they change): the    *)
(* row slots stand for both. Image bytes travel outside units (by hash)   *)
(* and are not modeled.                                                    *)
(*                                                                         *)
(* Mutant (constant): "none" is the code. Each other value breaks one rule *)
(* and must make TLC fail (see helper/verify.md).                        *)
(***************************************************************************)
\* Checked against (helper/models.py says which models are stale):
\* source: term/src/sync.rs sha256 539aaf8a0abe0c476c14122f3743bc2451bbc2dab9c0f51b0171f6a829d58a93
\* source: term/src/term.rs sha256 a7158c5d50ca0f8ee71415e0a534676e9d7a4115613a07906982dad578f77353
\* source: term/src/screen.rs sha256 8e1794f675c4c6e1ebe094b3ee7af6da59a04d797257adf6d517d9f7e1d08378
\* source: term/src/resize.rs sha256 130c735b23d2217faaaf883cdd279f2016e07581a2c7a7b0aeb03c87756e12ae
\* source: term/src/print.rs sha256 adf24a6bfd937394f65d2711ff37982adb5ab4f3a714715795ecb73a61a17c0c
\* source: term/src/osc.rs sha256 72c3eb4e9429298ad6e77b41fc570dfdc0cc9650507297e24ebc5500817b5773
\* source: term/src/pins.rs sha256 07cf4817f5a3293464c9c846eafc78207b3f3ecd3a7794a26339f28424fd5b50
\* source: term/src/place.rs sha256 909b745819cdfcb69d6d6b8ff39190ee025351ed8b6bc46c1e30c742517a2a46
\* source: term/src/graphics.rs sha256 1a1fca39dfad6a44b7d6e4834daeba753a165767fc77ad575acb31726ebfcdc4

EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS Rows,        \* rows of the primary buffer
          AltRows,     \* rows of the alternate buffer
          Contents,    \* what a row (and the meta) can hold
          MaxVersion,  \* the terminal makes calls until this version
          Limit,       \* entries a log keeps
          Ops,         \* which calls the terminal makes (each cfg covers a mix TLC can finish)
          Network,     \* FALSE: the terminal alone (its own rules at larger sizes)
          Live,        \* TRUE: the network calms at some point (for Converges); FALSE: it never does
          Mutant

Buffers == {0, 1}
Max(S) == CHOOSE x \in S : \A y \in S : y <= x
Range(f) == {f[x] : x \in DOMAIN f}
Restrict(f, D) == [x \in D |-> f[x]]
Put(f, k, v) == (k :> v) @@ f

VARIABLES
  version, ids, buf, moved, alt, cur, meta, lfloor, litems, \* the terminal
  spare,     \* mutant "spare_identity" only: the last row that left
  hist,      \* version -> the terminal's snapshot at that version
  logc,      \* position -> the entry pushed there (every position ever used)
  net,       \* units in flight
  calm,      \* the network stopped losing and duplicating
  shown, frames, layouts, rows, metas, rlog, \* the replica
  cursor, delivered, gaps                     \* the log's consumer

term == <<version, ids, buf, moved, alt, cur, meta, lfloor, litems, spare, hist, logc>>
replica == <<shown, frames, layouts, rows, metas, rlog>>
consumer == <<cursor, delivered, gaps>>
vars == <<term, net, calm, replica, consumer>>

-----------------------------------------------------------------------------
(* The terminal's units *)

LV(b) == Max({buf[b][i].ver : i \in 1..Len(buf[b])} \cup {moved[b]})
LEnd == lfloor + Len(litems)
Frame == [version |-> version, alt |-> alt, cur |-> cur,
          layouts |-> <<LV(0), LV(1)>>, meta |-> meta.ver, log |-> <<lfloor, LEnd>>]
Snap == [frame |-> Frame, bufs |-> <<buf[0], buf[1]>>, meta |-> meta.c]
Keys(b) == [i \in 1..Len(buf[b]) |-> <<buf[b][i].id, buf[b][i].ver>>]

\* Every unit has the same fields, so TLC compares any two.
U(k, key, ver, val) == [k |-> k, key |-> key, ver |-> ver, val |-> val]

Changes(since) ==
  IF version <= since THEN {} ELSE
    {U("frame", 0, version, Frame)}
    \cup {U("layout", b, LV(b), Keys(b)) : b \in {b \in Buffers : LV(b) > since}}
    \cup (IF meta.ver > since THEN {U("meta", 0, meta.ver, meta.c)} ELSE {})
    \cup {U("row", r.id, r.ver, r.c) : r \in {r \in Range(buf[0]) \cup Range(buf[1]) : r.ver > since}}

LogUnits(from) == {U("log", p, 0, litems[p - lfloor + 1].c) : p \in {p \in from..LEnd - 1 : p >= lfloor}}

-----------------------------------------------------------------------------
(* The terminal's calls *)

Shown == alt
Fresh(n, s, c) == [id |-> n, ver |-> s, c |-> c]

\* After a call: the version moves on and the snapshot is recorded.
Commit(s) == /\ version' = s
             /\ hist' = Put(hist, s, Snap')
             /\ UNCHANGED <<net, calm, replica, consumer>>

\* The terminal makes calls until MaxVersion, and only while the network has not calmed: it may stop at any
\* version first, so convergence is checked from every version it can end at.
Call(op) == op \in Ops /\ version < MaxVersion /\ ~calm

\* The row's content changes (to the other value: changing back later gives the same content a new version).
Write(y) ==
  LET s == version + 1
      row == buf[Shown][y]
      c == CHOOSE c \in Contents : c # row.c
      new == IF Mutant = "unstamped_write" THEN [row EXCEPT !.c = c] ELSE [row EXCEPT !.c = c, !.ver = s]
  IN /\ Call("Write")
     /\ buf' = [buf EXCEPT ![Shown][y] = new]
     /\ UNCHANGED <<spare, ids, moved, alt, cur, meta, lfloor, litems, logc>>
     /\ Commit(s)

\* Row i leaves; a fresh blank row comes in at j (of the remaining rows).
\* Mutant "spare_identity": the row coming in is the last one that left, with its id, version and content.
Shift(i, j) ==
  LET s == version + 1
      rest == SubSeq(buf[Shown], 1, i - 1) \o SubSeq(buf[Shown], i + 1, Len(buf[Shown]))
      back == Mutant = "spare_identity" /\ spare # <<>>
      in == IF back THEN spare ELSE Fresh(ids + 1, s, 0)
      new == SubSeq(rest, 1, j - 1) \o <<in>> \o SubSeq(rest, j, Len(rest))
  IN /\ Call("Shift")
     /\ buf' = [buf EXCEPT ![Shown] = new]
     /\ ids' = IF back THEN ids ELSE ids + 1
     /\ moved' = [moved EXCEPT ![Shown] = s]
     /\ spare' = IF Mutant = "spare_identity" THEN buf[Shown][i] ELSE spare
     /\ UNCHANGED <<alt, cur, meta, lfloor, litems, logc>>
     /\ Commit(s)

Cursor ==
  /\ Call("Cursor")
  /\ cur' = 1 - cur
  /\ UNCHANGED <<spare, buf, ids, moved, alt, meta, lfloor, litems, logc>>
  /\ Commit(version + 1)

\* 1049 on, 1047 off erase the alternate screen: every row cleared (stamped even if blank).
Switch(erase) ==
  LET s == version + 1 IN
  /\ Call("Switch")
  /\ alt' = 1 - alt
  /\ buf' = IF erase
            THEN [buf EXCEPT ![1] = [i \in 1..Len(buf[1]) |-> [buf[1][i] EXCEPT !.c = 0, !.ver = s]]]
            ELSE buf
  /\ UNCHANGED <<spare, ids, moved, cur, meta, lfloor, litems, logc>>
  /\ Commit(s)

Meta(c) ==
  /\ Call("Meta")
  /\ c # meta.c
  /\ meta' = [ver |-> version + 1, c |-> c]
  /\ UNCHANGED <<spare, buf, ids, moved, alt, cur, lfloor, litems, logc>>
  /\ Commit(version + 1)

\* `Log::push`; the entry's content is the version it was pushed at, unique per position.
Push ==
  LET s == version + 1
      items == Append(litems, [c |-> s])
  IN /\ Call("Push")
     /\ litems' = IF Len(items) > Limit THEN Tail(items) ELSE items
     /\ lfloor' = IF Len(items) > Limit THEN lfloor + 1 ELSE lfloor
     /\ logc' = Put(logc, LEnd, s)
     /\ UNCHANGED <<spare, buf, ids, moved, alt, cur, meta>>
     /\ Commit(s)

Clear ==
  /\ Call("Clear")
  /\ lfloor' = LEnd
  /\ litems' = <<>>
  /\ UNCHANGED <<spare, buf, ids, moved, alt, cur, meta, logc>>
  /\ Commit(version + 1)

Resize ==
  LET s == version + 1
      renew(b, base) == [i \in 1..Len(buf[b]) |-> Fresh(base + i, s, buf[b][i].c)]
  IN /\ Call("Resize")
     /\ buf' = [b \in Buffers |-> renew(b, ids + b * Rows)]
     /\ ids' = ids + Rows + AltRows
     /\ moved' = [b \in Buffers |-> s]
     /\ UNCHANGED <<spare, alt, cur, meta, lfloor, litems, logc>>
     /\ Commit(version + 1)


-----------------------------------------------------------------------------
(* The replica (Replica::apply, complete, collect) *)

NoFrame == [version |-> 0, alt |-> 0, cur |-> 0, layouts |-> <<0, 0>>, meta |-> 0, log |-> <<0, 0>>]

\* The frame's layouts are held, and every row they list, at exactly those versions.
Complete(f, ls, rs, ms) ==
  /\ f.meta \in DOMAIN ms
  /\ \A b \in Buffers : /\ <<b, f.layouts[b + 1]>> \in DOMAIN ls
                        /\ \A i \in DOMAIN ls[<<b, f.layouts[b + 1]>>] : ls[<<b, f.layouts[b + 1]>>][i] \in DOMAIN rs

\* Mutant "newest_wins": a frame is shown once a layout and a row are held for every id it names,
\* each at its newest version held (per-unit "newest wins", no exact versions).
NewestLayout(b, ls) == Max({k[2] : k \in {k \in DOMAIN ls : k[1] = b}})
NewestRow(id, rs) == Max({k[2] : k \in {k \in DOMAIN rs : k[1] = id}})
Loose(f, ls, rs, ms) ==
  /\ ms # <<>>
  /\ \A b \in Buffers : /\ \E k \in DOMAIN ls : k[1] = b
                        /\ \A i \in DOMAIN ls[<<b, NewestLayout(b, ls)>>] :
                             \E k \in DOMAIN rs : k[1] = ls[<<b, NewestLayout(b, ls)>>][i][1]
Usable(f, ls, rs, ms) == IF Mutant = "newest_wins" THEN Loose(f, ls, rs, ms) ELSE Complete(f, ls, rs, ms)

Apply(u) ==
  LET fs == IF u.k = "frame" /\ (u.val.version > shown.version \/ shown.version = 0 \/ Mutant = "older_frames")
            THEN Put(frames, u.ver, u.val) ELSE frames
      ls == IF u.k = "layout" THEN Put(layouts, <<u.key, u.ver>>, u.val) ELSE layouts
      rs == IF u.k = "row" THEN Put(rows, <<u.key, u.ver>>, u.val) ELSE rows
      ms == IF u.k = "meta" THEN Put(metas, u.ver, u.val) ELSE metas
      lg == IF u.k = "log" THEN Put(rlog, u.key, u.val) ELSE rlog
      ready == {v \in DOMAIN fs : Usable(fs[v], ls, rs, ms)}
  IN IF ready = {}
     THEN /\ frames' = fs /\ layouts' = ls /\ rows' = rs /\ metas' = ms /\ rlog' = lg
          /\ UNCHANGED shown
     ELSE LET f == fs[Max(ready)]
              used == UNION {Range(ls[<<b, f.layouts[b + 1]>>]) : b \in Buffers}
              keepRow(k) == IF Mutant = "collect_used" THEN k[2] > f.version ELSE k[2] > f.version \/ k \in used
          IN /\ shown' = f
             /\ frames' = Restrict(fs, {v \in DOMAIN fs : v > f.version})
             /\ layouts' = IF Mutant = "newest_wins" THEN ls
                           ELSE Restrict(ls, {k \in DOMAIN ls : k[2] > f.version \/ k[2] = f.layouts[k[1] + 1]})
             /\ rows' = IF Mutant = "newest_wins" THEN rs ELSE Restrict(rs, {k \in DOMAIN rs : keepRow(k)})
             /\ metas' = IF Mutant = "newest_wins" THEN ms ELSE Restrict(ms, {v \in DOMAIN ms : v > f.version \/ v = f.meta})
             /\ rlog' = Restrict(lg, {p \in DOMAIN lg : p >= f.log[1]})

\* What the replica shows (Replica::snapshot), in the shape of Snap.
RowsOf(b) ==
  IF Mutant = "newest_wins"
  THEN LET l == layouts[<<b, NewestLayout(b, layouts)>>]
       IN [i \in DOMAIN l |-> [id |-> l[i][1], ver |-> NewestRow(l[i][1], rows), c |-> rows[<<l[i][1], NewestRow(l[i][1], rows)>>]]]
  ELSE LET l == layouts[<<b, shown.layouts[b + 1]>>]
       IN [i \in DOMAIN l |-> [id |-> l[i][1], ver |-> l[i][2], c |-> rows[l[i]]]]
View == [frame |-> shown, bufs |-> <<RowsOf(0), RowsOf(1)>>,
         meta |-> IF Mutant = "newest_wins" THEN metas[Max(DOMAIN metas)] ELSE metas[shown.meta]]

-----------------------------------------------------------------------------
(* The network and the sender *)

\* Every unit the terminal produced at any version so far: a sender may send a change set from any base at
\* any time, and the network may lose, duplicate, reorder and delay each unit, so any of them may arrive at
\* any moment, any number of times. (This is the strongest network; no set of units in flight is needed.)
UnitsAt(v) ==
  LET h == hist[v] IN
  {U("frame", 0, v, h.frame), U("meta", 0, h.frame.meta, h.meta)}
  \cup {U("layout", b, h.frame.layouts[b + 1],
          [i \in DOMAIN h.bufs[b + 1] |-> <<h.bufs[b + 1][i].id, h.bufs[b + 1][i].ver>>]) : b \in Buffers}
  \cup {U("row", r.id, r.ver, r.c) : r \in Range(h.bufs[1]) \cup Range(h.bufs[2])}
Produced == UNION {UnitsAt(v) : v \in DOMAIN hist} \cup {U("log", p, 0, logc[p]) : p \in DOMAIN logc}

\* Mutant "consume_on_arrival": the app takes each log unit as it arrives (no cursor).
OnArrival(u) ==
  IF Mutant = "consume_on_arrival" /\ u.k = "log"
  THEN /\ delivered' = Append(delivered, <<u.key, u.val>>)
       /\ cursor' = Max({cursor, u.key + 1})
       /\ UNCHANGED gaps
  ELSE UNCHANGED consumer

\* A layout, row or meta at or below the shown version is either one the shown frame uses (held already, same
\* content: KeysUnique) or one no newer frame can use (CollectSafe); the code stores it until the next collect
\* drops it, without any effect on what is shown. The network skips those (it only shrinks the state space).
Late(u) == u.k \in {"layout", "row", "meta"} /\ u.ver <= shown.version

Arrive(u) ==
  /\ Network
  /\ ~calm
  /\ ~Late(u)
  /\ Apply(u)
  /\ OnArrival(u)
  /\ UNCHANGED <<term, calm, net>>

Calm ==
  /\ Network
  /\ Live
  /\ ~calm
  /\ calm' = TRUE
  /\ UNCHANGED <<term, net, replica, consumer>>

\* Once calm, the sender's rule: when nothing is in flight and the replica is behind, send the change set from
\* its acknowledged version and log entries from the consumer's cursor; the network delivers each, in any order.
\* Mutant "assume_delivered": always from the previous version, as if everything sent had arrived (mosh's
\* normal choice, 6.5, without its fall back to the acknowledged state).
Resend ==
  /\ calm
  /\ net = {}
  /\ shown.version # version \/ cursor # LEnd
  /\ net' = Changes(IF Mutant = "assume_delivered" THEN version - 1 ELSE shown.version) \cup LogUnits(cursor)
  /\ UNCHANGED <<term, calm, replica, consumer>>

\* Once calm, units arrive in the order the sender emits them (`changes`: frame, layouts, meta, rows; then log
\* entries by position). Every order is covered before the network calms, and sync.lean's `run_converges`
\* proves convergence for any order.
Rank(u) == <<CASE u.k = "frame" -> 0 [] u.k = "layout" -> 1 [] u.k = "meta" -> 2 [] u.k = "row" -> 3 [] OTHER -> 4,
             u.key, u.ver>>
Before(a, b) == \/ a[1] < b[1]
                \/ a[1] = b[1] /\ a[2] < b[2]
                \/ a[1] = b[1] /\ a[2] = b[2] /\ a[3] <= b[3]
First(u) == \A x \in net : Before(Rank(u), Rank(x))

Deliver(u) ==
  /\ First(u)
  /\ Apply(u)
  /\ OnArrival(u)
  /\ net' = net \ {u}
  /\ UNCHANGED <<term, calm>>

-----------------------------------------------------------------------------
(* The log's consumer *)

Consume ==
  /\ Mutant # "consume_on_arrival"
  /\ cursor \in DOMAIN rlog
  /\ delivered' = Append(delivered, <<cursor, rlog[cursor]>>)
  /\ cursor' = cursor + 1
  /\ UNCHANGED <<gaps, term, net, calm, replica>>

\* The terminal no longer holds what is below the shown frame's floor: a known gap.
\* Mutant "skip_to_end": the consumer jumps to the end of the shown frame's log instead of its floor.
Skip ==
  LET to == IF Mutant = "skip_to_end" THEN shown.log[2] ELSE shown.log[1] IN
  /\ to > cursor
  /\ gaps' = gaps \cup (cursor..to - 1)
  /\ cursor' = to
  /\ UNCHANGED <<delivered, term, net, calm, replica>>

Converged == shown.version = version /\ cursor = LEnd

\* The end of a run: the terminal made its calls and the network is off, or calmed and the replica caught up.
\* (Any other state without a next step is a deadlock TLC reports.)
Done == \/ version = MaxVersion /\ ~Network
        \/ calm /\ Converged /\ net = {}
        /\ UNCHANGED vars

-----------------------------------------------------------------------------

Init ==
  /\ version = 1
  /\ ids = Rows + AltRows
  /\ buf = [b \in Buffers |-> [i \in 1..<<Rows, AltRows>>[b + 1] |-> Fresh(b * Rows + i, 1, 0)]]
  /\ moved = [b \in Buffers |-> 1]
  /\ alt = 0
  /\ cur = 0
  /\ meta = [ver |-> 1, c |-> 0]
  /\ lfloor = 0
  /\ litems = <<>>
  /\ spare = <<>>
  /\ hist = (1 :> Snap)
  /\ logc = <<>>
  /\ net = {}
  /\ calm = FALSE
  /\ shown = NoFrame
  /\ frames = <<>>
  /\ layouts = <<>>
  /\ rows = <<>>
  /\ metas = <<>>
  /\ rlog = <<>>
  /\ cursor = 0
  /\ delivered = <<>>
  /\ gaps = {}

\* Every action is its own disjunct, so TLC's coverage names each.
Next ==
  \/ \E y \in 1..Len(buf[Shown]) : Write(y)
  \/ \E i, j \in 1..Len(buf[Shown]) : Shift(i, j)
  \/ Cursor
  \/ \E e \in BOOLEAN : Switch(e)
  \/ \E c \in Contents : Meta(c)
  \/ Push
  \/ Clear
  \/ Resize
  \/ \E u \in Produced : Arrive(u)
  \/ Calm
  \/ Resend
  \/ \E u \in net : Deliver(u)
  \/ Consume
  \/ Skip
  \/ Done

\* "Delivery eventually resumes": the network calms; then the sender keeps sending from the acknowledged
\* version and every unit it sends arrives; the consumer keeps reading.
Fairness ==
  /\ WF_vars(Calm)
  /\ WF_vars(Resend)
  /\ WF_vars(\E u \in net : Deliver(u))
  /\ WF_vars(Consume)
  /\ WF_vars(Skip)

Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
(* Properties *)

\* The terminal's own rule the replica builds on: one key, one content, over the whole history.
\* (Checked against every unit the terminal ever produced: hist holds every version's state.)
KeysUnique ==
  \A v, w \in DOMAIN hist :
    /\ \A b \in Buffers : hist[v].frame.layouts[b + 1] = hist[w].frame.layouts[b + 1]
                          => [i \in DOMAIN hist[v].bufs[b + 1] |-> <<hist[v].bufs[b + 1][i].id, hist[v].bufs[b + 1][i].ver>>]
                             = [i \in DOMAIN hist[w].bufs[b + 1] |-> <<hist[w].bufs[b + 1][i].id, hist[w].bufs[b + 1][i].ver>>]
    /\ \A r \in Range(hist[v].bufs[1]) \cup Range(hist[v].bufs[2]), q \in Range(hist[w].bufs[1]) \cup Range(hist[w].bufs[2]) :
         r.id = q.id /\ r.ver = q.ver => r.c = q.c
    /\ hist[v].frame.meta = hist[w].frame.meta => hist[v].meta = hist[w].meta

\* The user's rule: the replica never shows a state the terminal never had (nothing stitched from different
\* moments): what it shows is the terminal's whole snapshot at the shown version (frame, every row with its id,
\* version and content, the meta).
ShownInHistory == shown.version > 0 => /\ Usable(shown, layouts, rows, metas)
                                   /\ View = hist[shown.version]

\* Every log entry the consumer got is the one pushed at that position, in position order, each once.
LogExact ==
  /\ \A i \in DOMAIN delivered : delivered[i][1] \in DOMAIN logc /\ delivered[i][2] = logc[delivered[i][1]]
  /\ \A i, j \in DOMAIN delivered : i < j => delivered[i][1] < delivered[j][1]

\* Nothing is lost silently: every position below the cursor was delivered or is a gap the terminal dropped.
LogNoSilentLoss ==
  /\ \A p \in 0..cursor - 1 : p \in gaps \/ \E i \in DOMAIN delivered : delivered[i][1] = p
  /\ \A p \in gaps : p < lfloor

\* What lets `collect` drop units: a row, layout or meta at or below version v that a later state still uses is
\* one state v uses (rows that left never come back with their old version).
Rows_(h) == Range(h.bufs[1]) \cup Range(h.bufs[2])
CollectSafe ==
  \A v, w \in DOMAIN hist : v < w =>
    /\ \A r \in Rows_(hist[w]) : r.ver <= v => <<r.id, r.ver>> \in {<<q.id, q.ver>> : q \in Rows_(hist[v])}
    /\ \A b \in Buffers : hist[w].frame.layouts[b + 1] <= v => hist[w].frame.layouts[b + 1] = hist[v].frame.layouts[b + 1]
    /\ hist[w].frame.meta <= v => hist[w].frame.meta = hist[v].frame.meta

\* Versions never go back.
Monotone == [][shown'.version >= shown.version]_vars

\* Once delivery resumes, the replica shows the terminal's state and the consumer has every entry.
Converges == <>[]Converged

=============================================================================
