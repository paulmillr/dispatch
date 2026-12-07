------------------------------ MODULE replica ------------------------------
(***************************************************************************)
(* The mux crate's model (src/model.rs: create, update + settle, remove,   *)
(* commit, changes) and its receiver (src/replica.rs `Replica`).           *)
(*                                                                         *)
(* Sender: node 0 is the root; nodes 1..Ids are sessions, windows, panes,  *)
(* handed out in turn and given out again once free (`create`). A body is *)
(* (kind, children in order, active child, a name standing for every      *)
(* other field). One adapter edit per commit:                              *)
(*   Create   a node no container holds (out of the tree, not sent)        *)
(*   Place    a container takes a child (moved out of its old container), *)
(*            optionally as its active one; or lists it once more (settle *)
(*            keeps the first)                                             *)
(*   Detach   a container lets a child go (out of the tree)               *)
(*   Remove   a node and what it holds                                    *)
(*   Rename   any other field changes                                     *)
(*   Activate a container's active child changes (or none)                *)
(* `settle` as written: children that do not exist, cannot be children     *)
(* here or are listed again are dropped, an active node that is no child   *)
(* is cleared, dropped children are held by none, gained ones leave their  *)
(* old container. `commit` gives the next version to every node whose body *)
(* changed and to every node that came into the tree (with what is under   *)
(* it), and to every container above either (a unit names its children's  *)
(* versions): so the root's unit at a version is that whole tree.          *)
(*                                                                         *)
(* Units: a node's body and its children's exact versions; `changes(since)`*)
(* the tree's units newer than since, each before its children.            *)
(*                                                                         *)
(* Replica as written: ignores a unit no newer than the tree shown, stores *)
(* the others by (id, version); shows the newest root whose units it holds *)
(* all the way down at the exact versions named (from what it stores or    *)
(* the tree shown), if they make a tree (each child of a kind its          *)
(* container holds, no node twice, a version per child); then keeps only   *)
(* units newer than that tree.                                             *)
(*                                                                         *)
(* Network: before it calms, any unit the tree had at any version may      *)
(* arrive at any time, any number of times; once calm, the change set from *)
(* the version the replica shows arrives, in the order sent.               *)
(***************************************************************************)
\* Checked against (helper/models.py says which models are stale):
\* source: multiplexers/src/model.rs sha256 00b19e5f8a95f0d3e8a80a71975d2eb369ac4314477c11fb21bd1ef1de1db3ba
\* source: multiplexers/src/replica.rs sha256 f27abc0b77841c964e38831167fa3413174a2e86889d21413806a81261bd2fba
\* source: multiplexers/src/node.rs sha256 09f61a965e0e950a6566e02dc1718374ead297fb902ad5db7af17660c4367aba

EXTENDS Integers, Sequences, FiniteSets, TLC

CONSTANTS Ids,         \* node ids besides the root (1..Ids)
          MaxVersion,  \* the model commits until this version
          Kinds,       \* kinds of nodes the adapter creates
          Live,        \* TRUE: the network calms at some point
          Start,       \* "root": Model::new; "tree": root > session 1 > window 2 > pane 3, one commit
          Mutant

None == -1
Root == 0
Holds(p, c) == <<p, c>> \in {<<"root", "session">>, <<"session", "window">>, <<"window", "pane">>}
Max(S) == CHOOSE x \in S : \A y \in S : y <= x
Range(f) == {f[x] : x \in DOMAIN f}
Restrict(f, D) == [x \in D |-> f[x]]
Put(f, k, v) == (k :> v) @@ f
Has(s, x) == \E i \in DOMAIN s : s[i] = x
Without(s, x) == SelectSeq(s, LAMBDA y : y # x)

VARIABLES
  version, nodes, tree, next,  \* the model: nodes id -> [ver, parent, body]; tree: the ids in the tree at the last commit
  hist,                        \* version -> the tree's units then (id -> unit)
  shown, held,                 \* the replica: the tree shown (its units), units newer than it
  resends,                     \* change sets sent since the tree shown last moved (once calm)
  calm, net

model == <<version, nodes, tree, next, hist>>
replica == <<shown, held>>
vars == <<model, replica, resends, calm, net>>

-----------------------------------------------------------------------------
(* The model *)

Body(k) == [kind |-> k, ch |-> <<>>, act |-> None, name |-> 0]

RECURSIVE Firsts(_, _)
Firsts(s, seen) == IF s = <<>> THEN <<>>
                   ELSE IF Head(s) \in seen THEN Firsts(Tail(s), seen)
                   ELSE <<Head(s)>> \o Firsts(Tail(s), seen \cup {Head(s)})

\* `settle` after node id's body changed (`before`: its children before).
Settle(ns, id, before) ==
  LET b0 == ns[id].body
      fit == SelectSeq(b0.ch, LAMBDA c : c \in DOMAIN ns /\ Holds(b0.kind, ns[c].body.kind))
      ch == IF Mutant = "repeats" THEN fit ELSE Firsts(fit, {})
      b1 == [b0 EXCEPT !.ch = ch, !.act = IF Has(ch, b0.act) THEN b0.act ELSE None]
      lost == {c \in Range(before) : ~Has(ch, c) /\ c \in DOMAIN ns /\ ns[c].parent = id}
      gained == {c \in Range(ch) : ns[c].parent # id}
      left(p) == {c \in gained : ns[c].parent = p}
      detach(b, cs) == [b EXCEPT !.ch = SelectSeq(b.ch, LAMBDA c : c \notin cs),
                                 !.act = IF b.act \in cs THEN None ELSE b.act]
  IN [i \in DOMAIN ns |->
        IF i = id THEN [ns[i] EXCEPT !.body = b1]
        ELSE IF i \in lost THEN [ns[i] EXCEPT !.parent = None]
        ELSE IF i \in gained THEN [ns[i] EXCEPT !.parent = id]
        ELSE IF left(i) # {} /\ Mutant # "keep_old_container" THEN [ns[i] EXCEPT !.body = detach(ns[i].body, left(i))]
        ELSE ns[i]]

Update(ns, id, body) == Settle([ns EXCEPT ![id].body = body], id, ns[id].body.ch)

RECURSIVE Below(_, _)
\* A node and everything it holds (children that name it).
Below(ns, id) == {id} \cup UNION {Below(ns, c) : c \in {c \in Range(ns[id].body.ch) : ns[c].parent = id}}

RECURSIVE Reach(_, _)
\* The tree from node id: it and, through children lists, everything under it.
Reach(ns, id) == {id} \cup UNION {Reach(ns, c) : c \in {c \in Range(ns[id].body.ch) : c \in DOMAIN ns}}

RECURSIVE Up(_, _)
\* A node and every container above it.
Up(ns, id) == IF id = None \/ id \notin DOMAIN ns THEN {} ELSE {id} \cup Up(ns, ns[id].parent)

Unit(ns, i) == [id |-> i, ver |-> ns[i].ver, body |-> ns[i].body,
                vers |-> [k \in DOMAIN ns[i].body.ch |-> ns[ns[i].body.ch[k]].ver]]
TreeUnits(ns) == [i \in Reach(ns, Root) |-> Unit(ns, i)]

\* `commit`: a changed body or a node that came into the tree gets the next version, and every container above it.
\* Mutant "no_reentry": a node that comes back into the tree keeps its version. Mutant "body_only": containers
\* above a change keep theirs.
Commit(ns) ==
  LET v == version + 1
      changed == {i \in DOMAIN ns : i \notin DOMAIN nodes \/ nodes[i].body # ns[i].body}
                 \cup (IF Mutant = "no_reentry" THEN {} ELSE Reach(ns, Root) \ tree)
      stamped == IF Mutant = "body_only" THEN changed ELSE UNION {Up(ns, i) : i \in changed}
      ns2 == [i \in DOMAIN ns |-> IF i \in stamped THEN [ns[i] EXCEPT !.ver = v] ELSE ns[i]]
  IN /\ stamped # {}
     /\ version' = v
     /\ nodes' = ns2
     /\ tree' = Reach(ns2, Root)
     /\ hist' = Put(hist, v, TreeUnits(ns2))
     /\ UNCHANGED <<replica, resends, calm, net>>

Edit == version < MaxVersion /\ ~calm

\* Ids are handed out in turn: the first free one after the last given.
Free == {i \in 1..Ids : i \notin DOMAIN nodes}
NextId == CHOOSE i \in Free : \A j \in Free : (i + Ids - next - 1) % Ids <= (j + Ids - next - 1) % Ids

Create(k) ==
  /\ Edit
  /\ Free # {}
  /\ next' = NextId
  /\ Commit(Put(nodes, NextId, [ver |-> 0, parent |-> None, body |-> Body(k)]))

Place(c, p, active, again) ==
  LET b == nodes[p].body IN
  /\ Edit
  /\ Holds(b.kind, nodes[c].body.kind)
  /\ Commit(Update(nodes, p, [b EXCEPT !.ch = Append(IF again THEN b.ch ELSE Without(b.ch, c), c),
                                       !.act = IF active THEN c ELSE b.act]))
  /\ UNCHANGED next

Detach(c) ==
  LET p == nodes[c].parent IN
  /\ Edit
  /\ p # None
  /\ Commit(Update(nodes, p, [nodes[p].body EXCEPT !.ch = Without(@, c), !.act = IF @ = c THEN None ELSE @]))
  /\ UNCHANGED next

Remove(id) ==
  LET p == nodes[id].parent
      ns == IF p = None THEN nodes
            ELSE Update(nodes, p, [nodes[p].body EXCEPT !.ch = Without(@, id), !.act = IF @ = id THEN None ELSE @])
  IN /\ Edit
     /\ id # Root
     /\ Commit(Restrict(ns, DOMAIN ns \ Below(ns, id)))
     /\ UNCHANGED next

Rename(id) ==
  /\ Edit
  /\ id # Root
  /\ Commit(Update(nodes, id, [nodes[id].body EXCEPT !.name = 1 - @]))
  /\ UNCHANGED next

Activate(p, c) ==
  /\ Edit
  /\ c = None \/ Has(nodes[p].body.ch, c)
  /\ c # nodes[p].body.act
  /\ Commit(Update(nodes, p, [nodes[p].body EXCEPT !.act = c]))
  /\ UNCHANGED next

ModelNext ==
  \/ \E k \in Kinds : Create(k)
  \/ \E c, p \in DOMAIN nodes, a, g \in BOOLEAN : Place(c, p, a, g)
  \/ \E c \in DOMAIN nodes : Detach(c)
  \/ \E id \in DOMAIN nodes : Remove(id)
  \/ \E id \in DOMAIN nodes : Rename(id)
  \/ \E p \in DOMAIN nodes : \E c \in Range(nodes[p].body.ch) \cup {None} : Activate(p, c)

-----------------------------------------------------------------------------
(* The replica (Replica::apply, tree) *)

Ids_(us) == {x.id : x \in us}
Shown == IF \E x \in shown : x.id = Root THEN (CHOOSE x \in shown : x.id = Root).ver ELSE 0

\* The unit of node id at version v: stored (hh), or the tree shown's. Mutant "older_named": when the named version is
\* missing, the newest older one held or shown (units stitched from different trees).
Get(id, v, hh) ==
  LET exact == {x \in Range(hh) \cup shown : x.id = id /\ x.ver = v}
      older == {x \in Range(hh) \cup shown : x.id = id /\ x.ver < v}
  IN IF exact = {} /\ older # {} /\ Mutant = "older_named"
     THEN {CHOOSE x \in older : \A y \in older : y.ver <= x.ver}
     ELSE exact

\* The tree a root unit names: ok, with its units, when every unit is held at the exact version named, each child
\* of a kind its container holds, a version per child, no node twice. (Kinds go down a level per child, so the depth
\* is at most 4.) Mutant "repeats": a node may appear twice (and settle keeps a repeated child).
No == [ok |-> FALSE, units |-> {}]
RECURSIVE Walk(_, _)
Walk(u, hh) ==
  IF Len(u.body.ch) # Len(u.vers) THEN No
  ELSE LET kids == [k \in DOMAIN u.body.ch |-> Get(u.body.ch[k], u.vers[k], hh)]
       IN IF \E k \in DOMAIN kids : kids[k] = {} \/ ~Holds(u.body.kind, (CHOOSE x \in kids[k] : TRUE).body.kind)
          THEN No
          ELSE LET subs == [k \in DOMAIN kids |-> Walk(CHOOSE x \in kids[k] : TRUE, hh)]
               IN IF \E k \in DOMAIN subs : ~subs[k].ok THEN No
                  ELSE IF /\ Mutant # "repeats"
                          /\ \E i, j \in DOMAIN subs : i # j /\ Ids_(subs[i].units) \cap Ids_(subs[j].units) # {}
                       THEN No
                       ELSE [ok |-> TRUE, units |-> {u} \cup UNION {subs[k].units : k \in DOMAIN subs}]

\* Takes a unit; shows the newest root newer than the tree shown whose tree it holds whole; then keeps only units
\* newer than that tree. Mutant "accept_older": units and roots no newer than the tree shown are taken too.
Apply(u) ==
  IF u.ver <= Shown /\ Mutant # "accept_older" THEN UNCHANGED replica
  ELSE LET h == Put(held, <<u.id, u.ver>>, u)
           roots == {k \in DOMAIN h : k[1] = Root /\ (k[2] > Shown \/ Mutant = "accept_older")}
           whole == {k \in roots : Walk(h[k], h).ok}
       IN IF whole = {} THEN held' = h /\ UNCHANGED shown
          ELSE LET k == CHOOSE k \in whole : \A j \in whole : j[2] <= k[2] IN
               /\ shown' = Walk(h[k], h).units
               /\ held' = Restrict(h, {j \in DOMAIN h : j[2] > k[2]})

-----------------------------------------------------------------------------
(* The network *)

Produced == UNION {Range(hist[v]) : v \in DOMAIN hist}

Arrive(u) == /\ ~calm /\ Apply(u) /\ UNCHANGED <<model, resends, calm, net>>

Calm == /\ Live /\ ~calm /\ calm' = TRUE /\ UNCHANGED <<model, replica, resends, net>>

Converged == shown = Range(TreeUnits(nodes))

RECURSIVE Order(_)
\* Units, parents before children (by depth in the tree).
Order(us) == IF us = {} THEN <<>>
             ELSE LET x == CHOOSE x \in us : \A y \in us : Cardinality(Up(nodes, x.id)) <= Cardinality(Up(nodes, y.id))
                  IN <<x>> \o Order(us \ {x})

\* Once calm: when nothing is in flight and the replica is behind, the change set from the version it shows, in the
\* order sent (parents before children; the order only matters for when the root completes).
Resend ==
  /\ calm
  /\ net = <<>>
  /\ ~Converged
  /\ net' = Order({x \in Range(TreeUnits(nodes)) : x.ver > Shown})
  /\ resends' = IF resends < 2 THEN resends + 1 ELSE 2
  /\ UNCHANGED <<model, replica, calm>>

Deliver ==
  /\ net # <<>>
  /\ Apply(Head(net))
  /\ net' = Tail(net)
  /\ resends' = IF Shown' # Shown THEN 0 ELSE resends
  /\ UNCHANGED <<model, calm>>

\* The end of a run: calm, caught up, nothing in flight.
Done == calm /\ Converged /\ net = <<>> /\ UNCHANGED vars

-----------------------------------------------------------------------------

N(p, k, ch) == [ver |-> 1, parent |-> p, body |-> [Body(k) EXCEPT !.ch = ch, !.act = IF ch = <<>> THEN None ELSE ch[1]]]
Tree == (0 :> N(None, "root", <<1>>)) @@ (1 :> N(0, "session", <<2>>)) @@ (2 :> N(1, "window", <<3>>)) @@ (3 :> N(2, "pane", <<>>))

Init ==
  /\ version = 1
  /\ nodes = IF Start = "tree" THEN Tree ELSE (Root :> [ver |-> 1, parent |-> None, body |-> Body("root")])
  /\ tree = Reach(nodes, Root)
  /\ next = IF Start = "tree" THEN 3 ELSE 0
  /\ hist = (1 :> TreeUnits(nodes))
  /\ shown = {}
  /\ held = <<>>
  /\ resends = 0
  /\ calm = FALSE
  /\ net = <<>>

Next ==
  \/ ModelNext
  \/ \E u \in Produced : Arrive(u)
  \/ Calm
  \/ Resend
  \/ Deliver
  \/ Done

Fairness == WF_vars(Calm) /\ WF_vars(Resend) /\ WF_vars(Deliver)

Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
(* Properties *)

\* The model is whole: every listed child exists, is of a kind its container holds, names it, is listed once; every
\* node with a parent is listed by it.
ModelWhole ==
  \A i \in DOMAIN nodes :
    /\ \A k \in DOMAIN nodes[i].body.ch :
         LET c == nodes[i].body.ch[k] IN
         c \in DOMAIN nodes /\ Holds(nodes[i].body.kind, nodes[c].body.kind) /\ nodes[c].parent = i
    /\ \A k, j \in DOMAIN nodes[i].body.ch : nodes[i].body.ch[k] = nodes[i].body.ch[j] => k = j
    /\ nodes[i].parent # None => nodes[i].parent \in DOMAIN nodes /\ Has(nodes[nodes[i].parent].body.ch, i)

\* One (id, version), one unit, over the tree's whole history.
KeysUnique == \A v, w \in DOMAIN hist : \A i \in DOMAIN hist[v] \cap DOMAIN hist[w] :
                hist[v][i].ver = hist[w][i].ver => hist[v][i] = hist[w][i]

\* What lets the replica drop units no newer than the tree it shows: a unit a later tree names, at a version at or
\* below v, is in the tree at v (a node that left comes back at a new version).
CollectSafe == \A v, w \in DOMAIN hist : v < w => \A i \in DOMAIN hist[w] : hist[w][i].ver <= v =>
                 i \in DOMAIN hist[v] /\ hist[v][i] = hist[w][i]

\* The user's rule: what the replica shows is a tree the model had (exactly, unit by unit), or nothing yet.
ShownInHistory == shown = {} \/ \E v \in DOMAIN hist : shown = Range(hist[v])

\* No node shown twice.
NoTwice == \A x \in shown : \A y \in shown : \A i \in DOMAIN x.body.ch, j \in DOMAIN y.body.ch :
             x.body.ch[i] = y.body.ch[j] => x.id = y.id /\ i = j

Monotone == [][Shown' >= Shown]_vars

\* Once calm, one change set from what the replica shows brings it to the model's tree: a second one is never sent
\* while the tree shown stays the same. (Calm delivery is in order, so this is convergence as a safety property.)
OneResend == resends <= 1

Converges == <>[]Converged

=============================================================================
