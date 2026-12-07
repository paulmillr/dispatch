/-
The mux receiver (src/replica.rs `Replica`) for every size and depth: a tree it shows is exactly the model's tree at
that version, whatever units arrived, in whatever order, with whatever else it holds. Core Lean only; check with
`lean replica.lean`.

The model (what it abstracts away): a unit is (id, version, the (id, version) of each child it names); bodies,
kinds, layouts and names are left out (they ride along in a unit and are equal whenever the units are). `tree w id`
is the unit of node `id` in the model's tree at version w, if the node is in it. What the model guarantees (checked
by TLC in replica.tla at small sizes: KeysUnique; and by the crate's tests): one (id, version), one unit over the
whole history (`Unique`); a tree names, for each child, a unit that tree has at that version (`Closed`).
The replica looks a unit up by (id, version) among what it stores and the tree it shows (`get`); every unit there is
one the model produced (`Sound`). The walk follows the children from a root; `walk` fails when a unit is missing.
-/

-- Checked against (helper/models.py says which models are stale):
-- source: multiplexers/src/replica.rs sha256 f27abc0b77841c964e38831167fa3413174a2e86889d21413806a81261bd2fba

namespace MuxReplica

structure Unit where
  id : Nat
  ver : Nat
  kids : List (Nat × Nat)

structure History where
  tree : Nat → Nat → Option Unit

variable (h : History)

def Unique : Prop := ∀ v w i u x, h.tree v i = some u → h.tree w i = some x → u.ver = x.ver → u = x

def Closed : Prop := ∀ v i u c cv, h.tree v i = some u → (c, cv) ∈ u.kids → ∃ x, h.tree v c = some x ∧ x.ver = cv

/-- The model's tree at w, looked up by (id, version). -/
def histGet (w : Nat) (k : Nat × Nat) : Option Unit :=
  match h.tree w k.1 with
  | some u => if u.ver = k.2 then some u else none
  | none => none

/-- Every unit the replica can look up is one the model produced under that key. -/
def Sound (get : Nat × Nat → Option Unit) : Prop :=
  ∀ k u, get k = some u → u.id = k.1 ∧ u.ver = k.2 ∧ ∃ v, h.tree v k.1 = some u

mutual
/-- Following children from key k, with fuel: the units reached, or none when one is missing. -/
def walk (get : Nat × Nat → Option Unit) : Nat → Nat × Nat → Option (List Unit)
  | 0, _ => none
  | n + 1, k =>
    match get k with
    | none => none
    | some u =>
      match walkAll get n u.kids with
      | none => none
      | some us => some (u :: us)
def walkAll (get : Nat × Nat → Option Unit) : Nat → List (Nat × Nat) → Option (List Unit)
  | _, [] => some []
  | n, k :: ks =>
    match walk get n k, walkAll get n ks with
    | some a, some b => some (a ++ b)
    | _, _ => none
end

/-- A key in the model's tree at w is looked up the same by a sound replica and by the model. -/
theorem get_agrees (hu : Unique h) {get : Nat × Nat → Option Unit} (hs : Sound h get) {w : Nat} {k : Nat × Nat}
    {x : Unit} (hx : h.tree w k.1 = some x) (hxv : x.ver = k.2) {u : Unit} (hg : get k = some u) :
    histGet h w k = some u := by
  obtain ⟨_, hver, v, hv⟩ := hs k u hg
  have : u = x := hu v w k.1 u x hv hx (by rw [hver, hxv])
  subst this
  unfold histGet
  rw [hx]
  simp [hver]

mutual
theorem walk_exact (hu : Unique h) (hc : Closed h) {get : Nat × Nat → Option Unit} (hs : Sound h get) (w : Nat) :
    ∀ (n : Nat) (k : Nat × Nat) (us : List Unit), (∃ x, h.tree w k.1 = some x ∧ x.ver = k.2) →
      walk get n k = some us → walk (histGet h w) n k = some us
  | 0, _, _, _, hwk => by simp [walk] at hwk
  | n + 1, k, us, ⟨x, hx, hxv⟩, hwk => by
    unfold walk at hwk ⊢
    cases hg : get k with
    | none => rw [hg] at hwk; simp at hwk
    | some u =>
      have hh := get_agrees h hu hs hx hxv hg
      have hu' : h.tree w k.1 = some u := by
        obtain ⟨_, hver, v, hv⟩ := hs k u hg
        have : u = x := hu v w k.1 u x hv hx (by rw [hver, hxv])
        rw [this]
        exact hx
      have hkids : ∀ c ∈ u.kids, ∃ y, h.tree w c.1 = some y ∧ y.ver = c.2 := fun c hcm =>
        hc w k.1 u c.1 c.2 hu' hcm
      rw [hg] at hwk
      rw [hh]
      simp only at hwk ⊢
      cases ha : walkAll get n u.kids with
      | none => rw [ha] at hwk; simp at hwk
      | some vs =>
        rw [ha] at hwk
        rw [walkAll_exact hu hc hs w n u.kids vs hkids ha]
        exact hwk
theorem walkAll_exact (hu : Unique h) (hc : Closed h) {get : Nat × Nat → Option Unit} (hs : Sound h get)
    (w : Nat) : ∀ (n : Nat) (ks : List (Nat × Nat)) (us : List Unit),
      (∀ c ∈ ks, ∃ y, h.tree w c.1 = some y ∧ y.ver = c.2) →
      walkAll get n ks = some us → walkAll (histGet h w) n ks = some us
  | n, [], us, _, hwk => by simpa [walkAll] using hwk
  | n, k :: ks, us, hin, hwk => by
    unfold walkAll at hwk ⊢
    cases ha : walk get n k with
    | none => rw [ha] at hwk; simp at hwk
    | some a =>
      cases hb : walkAll get n ks with
      | none => rw [ha, hb] at hwk; simp at hwk
      | some b =>
        rw [ha, hb] at hwk
        rw [walk_exact hu hc hs w n k a (hin k (List.mem_cons_self ..)) ha,
            walkAll_exact hu hc hs w n ks b (fun c hcm => hin c (List.mem_cons_of_mem _ hcm)) hb]
        exact hwk
end

/-- The user's rule, for every size: a tree the replica shows (the walk from a root unit of version r succeeded)
is the model's tree at a version w whose root has version r: the same units, in the same walk. -/
theorem shows_a_tree_the_model_had (hu : Unique h) (hc : Closed h) {get : Nat × Nat → Option Unit}
    (hs : Sound h get) {w root r n : Nat} {us : List Unit} (hroot : ∃ x, h.tree w root = some x ∧ x.ver = r)
    (hwk : walk get n (root, r) = some us) : walk (histGet h w) n (root, r) = some us :=
  walk_exact h hu hc hs w n (root, r) us hroot hwk

/-- The same with nothing assumed about the root: whatever tree the replica's walk returns, the model had it at
some version. -/
theorem shown_in_history (hu : Unique h) (hc : Closed h) {get : Nat × Nat → Option Unit} (hs : Sound h get)
    {root r n : Nat} {us : List Unit} (hwk : walk get n (root, r) = some us) :
    ∃ w, walk (histGet h w) n (root, r) = some us := by
  cases n with
  | zero => simp [walk] at hwk
  | succ m =>
    have hwk' := hwk
    unfold walk at hwk'
    cases hg : get (root, r) with
    | none => rw [hg] at hwk'; simp at hwk'
    | some u =>
      obtain ⟨_, hver, v, hv⟩ := hs (root, r) u hg
      exact ⟨v, shows_a_tree_the_model_had h hu hc hs ⟨u, hv, hver⟩ hwk⟩

end MuxReplica

#print axioms MuxReplica.get_agrees
#print axioms MuxReplica.walk_exact
#print axioms MuxReplica.walkAll_exact
#print axioms MuxReplica.shows_a_tree_the_model_had
#print axioms MuxReplica.shown_in_history
