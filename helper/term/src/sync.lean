/-
The term replica (src/sync.rs `Replica`) for every size: what it shows is exactly the terminal's state at the
shown version, whatever units arrived in whatever order; and a change set from a base at or before what it shows
brings it to that change set's version. Core Lean only; check with `lean sync.lean`.

The model (what it abstracts away):
- A unit key `K` (a layout's (buffer, version), a row's (id, version), a meta version) and a content `C`.
  `unit v k = some c`: the terminal's state at version v has unit k with content c. Ids, buffers, cells, the
  display and the logs are not modeled; the frame is the list `top v` of keys it names (layouts, meta); a
  content names further keys `sub c` (a layout's rows). Two levels, as in the code.
- The replica's store maps keys to contents (overwriting on arrival, as the code's maps do). A frame at version v
  may be shown once complete: every key it names is held, and every key the held contents name. `collect` keeps a
  key when its version is above the shown one or the shown frame uses it.
- What the terminal guarantees (checked by TLC in sync.tla at small sizes: KeysUnique, CollectSafe; and by the
  crate's tests): one key, one content over the whole history (`Unique`); every state is closed (`Closed`);
  a unit at v carries a version at most v (`Stamped`); a key a later state needs, with a version at or below v,
  is needed by the state at v (`CollectSafe`).
-/

-- Checked against (helper/models.py says which models are stale):
-- source: term/src/sync.rs sha256 539aaf8a0abe0c476c14122f3743bc2451bbc2dab9c0f51b0171f6a829d58a93

namespace TermSync

structure History (K C : Type) where
  unit : Nat → K → Option C
  top : Nat → List K
  sub : C → List K
  ver : K → Nat

variable {K C : Type} (h : History K C)

def Unique : Prop := ∀ v w k c d, h.unit v k = some c → h.unit w k = some d → c = d

def Closed : Prop :=
  (∀ v k, k ∈ h.top v → ∃ c, h.unit v k = some c) ∧
  (∀ v k c k', h.unit v k = some c → k' ∈ h.sub c → ∃ d, h.unit v k' = some d)

/-- The keys the state at v is made of: what its frame names and what those contents name. -/
def Needs (v : Nat) (k : K) : Prop :=
  k ∈ h.top v ∨ ∃ t c, t ∈ h.top v ∧ h.unit v t = some c ∧ k ∈ h.sub c

def Stamped : Prop := ∀ v k c, h.unit v k = some c → h.ver k ≤ v

def CollectSafe : Prop := ∀ v w k, v < w → Needs h w k → h.ver k ≤ v → Needs h v k

/-- Every content the store holds is one the terminal had under that key. -/
def Sound (store : K → Option C) : Prop := ∀ k c, store k = some c → ∃ v, h.unit v k = some c

/-- `Replica::complete`, reading the held contents (as the code reads held layouts). -/
def Complete (store : K → Option C) (v : Nat) : Prop :=
  ∀ t, t ∈ h.top v → ∃ c, store t = some c ∧ ∀ k, k ∈ h.sub c → ∃ d, store k = some d

/-- A held content is the terminal's content at any version that has the key. -/
theorem held_is_history (hu : Unique h) {store : K → Option C} (hs : Sound h store)
    {k : K} {c d : C} {v : Nat} (hk : store k = some c) (hv : h.unit v k = some d) : c = d := by
  obtain ⟨w, hw⟩ := hs k c hk
  exact hu w v k c d hw hv

/-- Exactness: a complete frame shows the terminal's state at its version, key by key. Nothing here depends on
the order units arrived in: only on which keys are held. -/
theorem exactness (hu : Unique h) (hc : Closed h) {store : K → Option C} (hs : Sound h store) {v : Nat}
    (hf : Complete h store v) : ∀ k, Needs h v k → store k = h.unit v k := by
  intro k hk
  rcases hk with ht | ⟨t, c, ht, htc, hkc⟩
  · obtain ⟨c, hsc, _⟩ := hf k ht
    obtain ⟨d, hd⟩ := hc.1 v k ht
    have := held_is_history h hu hs hsc hd
    subst this
    exact hsc.trans hd.symm
  · obtain ⟨c', hsc', hsub⟩ := hf t ht
    have hcc : c' = c := held_is_history h hu hs hsc' htc
    subst hcc
    obtain ⟨d, hsd⟩ := hsub k hkc
    obtain ⟨d', hd'⟩ := hc.2 v t c' k htc hkc
    have := held_is_history h hu hs hsd hd'
    subst this
    exact hsd.trans hd'.symm

/-- Completeness only depends on which needed keys are held. -/
theorem complete_iff (hu : Unique h) (hc : Closed h) {store : K → Option C} (hs : Sound h store) (v : Nat) :
    Complete h store v ↔ ∀ k, Needs h v k → ∃ d, store k = some d := by
  constructor
  · intro hf k hk
    have := exactness h hu hc hs hf k hk
    rcases hk with ht | ⟨t, c, ht, htc, hkc⟩
    · obtain ⟨d, hd⟩ := hc.1 v k ht
      exact ⟨d, this.trans hd⟩
    · obtain ⟨d, hd⟩ := hc.2 v t c k htc hkc
      exact ⟨d, this.trans hd⟩
  · intro hall t ht
    obtain ⟨c, hsc⟩ := hall t (Or.inl ht)
    refine ⟨c, hsc, fun k hk => ?_⟩
    obtain ⟨d, hd⟩ := hc.1 v t ht
    have hcd : c = d := held_is_history h hu hs hsc hd
    subst hcd
    exact hall k (Or.inr ⟨t, c, ht, hd, hk⟩)

/-! ## The replica as steps -/

open Classical

structure Replica (K C : Type) where
  shown : Nat               -- 0: nothing shown yet
  frames : Nat → Prop       -- frames held (newer than the shown one)
  store : K → Option C

noncomputable def collectC (store : K → Option C) (v : Nat) : K → Option C :=
  fun k => if h.ver k > v ∨ Needs h v k then store k else none

/-- What may happen to a replica: a unit the terminal had arrives (any version, any number of times, any order);
a frame arrives (kept when newer than the one shown, or nothing is shown); a held complete frame newer than the
shown one is shown, older held frames go, and `collect` runs. (The code always shows the newest complete one;
allowing any newer complete one covers that.) -/
inductive Step : Replica K C → Replica K C → Prop where
  | unit (r : Replica K C) (v : Nat) (k : K) (c : C) :
      h.unit v k = some c →
      Step r { r with store := fun k' => if k' = k then some c else r.store k' }
  | frame (r : Replica K C) (v : Nat) :
      (v > r.shown ∨ r.shown = 0) →
      Step r { r with frames := fun w => w = v ∨ r.frames w }
  | present (r : Replica K C) (v : Nat) :
      r.frames v → v > r.shown → Complete h r.store v →
      Step r { shown := v, frames := fun w => r.frames w ∧ w > v, store := collectC h r.store v }

/-- The invariant: the store is sound, and the shown frame is complete. -/
def Inv (r : Replica K C) : Prop := Sound h r.store ∧ (r.shown > 0 → Complete h r.store r.shown)

theorem collect_of {store : K → Option C} {v : Nat} {k : K} (hk : h.ver k > v ∨ Needs h v k) :
    collectC h store v k = store k := by
  unfold collectC
  simp [hk]

theorem collect_sound {store : K → Option C} (hs : Sound h store) (v : Nat) : Sound h (collectC h store v) := by
  intro k c hk
  unfold collectC at hk
  split at hk
  · exact hs k c hk
  · simp at hk

theorem collect_complete (hu : Unique h) (hc : Closed h) {store : K → Option C} (hs : Sound h store) {v : Nat}
    (hf : Complete h store v) : Complete h (collectC h store v) v := by
  have keep : ∀ k, Needs h v k → collectC h store v k = store k := fun k hk => collect_of h (Or.inr hk)
  rw [complete_iff h hu hc (collect_sound h hs v)]
  intro k hk
  rw [keep k hk]
  exact (complete_iff h hu hc hs v).1 hf k hk

theorem step_inv (hu : Unique h) (hc : Closed h) {r r' : Replica K C} (hi : Inv h r) (hs : Step h r r') :
    Inv h r' := by
  obtain ⟨hsound, hshown⟩ := hi
  cases hs with
  | unit v k c hvk =>
    have hsound' : Sound h (fun k' => if k' = k then some c else r.store k') := by
      intro k' c' hk'
      by_cases hkk : k' = k
      · subst hkk
        simp at hk'
        subst hk'
        exact ⟨v, hvk⟩
      · simp [hkk] at hk'
        exact hsound k' c' hk'
    refine ⟨hsound', fun hpos => ?_⟩
    -- the store only grew, and a key that was held keeps its content (one key, one content)
    rw [complete_iff h hu hc hsound']
    intro k' hk'
    by_cases hkk : k' = k
    · subst hkk
      exact ⟨c, by simp⟩
    · obtain ⟨d, hd⟩ := (complete_iff h hu hc hsound r.shown).1 (hshown hpos) k' hk'
      exact ⟨d, by simp [hkk, hd]⟩
  | frame v _ => exact ⟨hsound, hshown⟩
  | present v _ _ hf =>
    exact ⟨collect_sound h hsound v, fun _ => collect_complete h hu hc hsound hf⟩

/-- What a replica shows is the terminal's state at that version, after any run from a new replica. -/
theorem shows_only_states_the_terminal_had (hu : Unique h) (hc : Closed h) {r : Replica K C}
    (hi : Inv h r) (hpos : r.shown > 0) : ∀ k, Needs h r.shown k → r.store k = h.unit r.shown k :=
  exactness h hu hc hi.1 (hi.2 hpos)

theorem new_inv : Inv h ({ shown := 0, frames := fun _ => False, store := fun _ => none } : Replica K C) :=
  ⟨fun _ _ hk => by simp at hk, fun hpos => absurd hpos (Nat.lt_irrefl 0)⟩

/-- Versions never go back. -/
theorem step_monotone {r r' : Replica K C} (hs : Step h r r') : r.shown ≤ r'.shown := by
  cases hs with
  | unit => exact Nat.le_refl _
  | frame => exact Nat.le_refl _
  | present v _ hv _ => exact Nat.le_of_lt hv

/-! ## Convergence: a change set from a base at or before the shown version

`changes(b)` at version w is the frame w and every unit of the state at w with a version above b. While the
replica shows less than w, every needed key of w it holds stays held (collect keeps it: CollectSafe), so once
all of them arrived, frame w is complete. -/

/-- Keys of w the replica holds and keeps: all needed keys of w at or below `b`, and the arrived ones. -/
def Holds (w : Nat) (got : K → Prop) (r : Replica K C) : Prop :=
  ∀ k, Needs h w k → (got k ∨ h.ver k ≤ r.shown) → ∃ d, r.store k = some d

theorem collect_keeps (hcs : CollectSafe h) {store : K → Option C} {u w : Nat} (huw : u < w) {k : K}
    (hk : Needs h w k) : collectC h store u k = store k := by
  by_cases hv : h.ver k > u
  · exact collect_of h (Or.inl hv)
  · exact collect_of h (Or.inr (hcs u w k huw hk (by omega)))

/-- One step keeps `Holds` while the shown version stays below w; an arriving needed key of w counts as got. -/
theorem holds_step (hu : Unique h) (hc : Closed h) (hcs : CollectSafe h) {w : Nat} {got : K → Prop}
    {r r' : Replica K C} (hi : Inv h r) (hh : Holds h w got r) (hs : Step h r r') (hlt : r'.shown < w) :
    Holds h w got r' := by
  cases hs with
  | unit v k c hvk =>
    intro k' hk' hg
    by_cases hkk : k' = k
    · subst hkk; exact ⟨c, by simp⟩
    · obtain ⟨d, hd⟩ := hh k' hk' hg
      exact ⟨d, by simp [hkk, hd]⟩
  | frame v _ => exact hh
  | present u hfr hu' hf =>
    intro k hk hg
    have huw : u < w := hlt
    show ∃ d, collectC h r.store u k = some d
    rw [collect_keeps h hcs huw hk]
    rcases hg with hgot | hle
    · exact hh k hk (Or.inl hgot)
    · -- a needed key of w at or below u is needed by u, so the complete frame u has it
      have hku : Needs h u k := hcs u w k huw hk hle
      exact (complete_iff h hu hc hi.1 u).1 hf k hku

/-- At the start (base b at or below the shown version, shown frame complete), `Holds` holds with nothing got. -/
theorem holds_start (hu : Unique h) (hc : Closed h) (hcs : CollectSafe h) {w : Nat} {r : Replica K C}
    (hi : Inv h r) (hpos : r.shown > 0) (hlt : r.shown < w) : Holds h w (fun _ => False) r := by
  intro k hk hg
  rcases hg with hf | hle
  · exact hf.elim
  · exact (complete_iff h hu hc hi.1 r.shown).1 (hi.2 hpos) k (hcs r.shown w k hlt hk hle)

/-- Once every needed key of w above b arrived (got), with b at or below the shown version, frame w is
complete: the replica can show w (the code then shows w or a newer complete frame). -/
theorem converges (hu : Unique h) (hc : Closed h) {w b : Nat} {got : K → Prop} {r : Replica K C}
    (hi : Inv h r) (hh : Holds h w got r) (hb : b ≤ r.shown)
    (hall : ∀ k, Needs h w k → h.ver k > b → got k) : Complete h r.store w := by
  rw [complete_iff h hu hc hi.1]
  intro k hk
  by_cases hv : h.ver k > b
  · exact hh k hk (Or.inl (hall k hk hv))
  · exact hh k hk (Or.inr (by omega))

/-- A run from r0: any steps; the keys that arrived as units are recorded. -/
inductive Run (r0 : Replica K C) : Replica K C → (K → Prop) → Prop where
  | start : Run r0 r0 (fun _ => False)
  | unit {r : Replica K C} {got : K → Prop} (v : Nat) (k : K) (c : C) :
      Run r0 r got → h.unit v k = some c →
      Run r0 { r with store := fun k' => if k' = k then some c else r.store k' } (fun k' => got k' ∨ k' = k)
  | other {r r' : Replica K C} {got : K → Prop} : Run r0 r got → Step h r r' → Run r0 r' got

theorem run_inv (hu : Unique h) (hc : Closed h) {r0 r : Replica K C} {got : K → Prop} (h0 : Inv h r0)
    (hr : Run h r0 r got) : Inv h r := by
  induction hr with
  | start => exact h0
  | unit v k c _ hvk ih => exact step_inv h hu hc ih (Step.unit _ v k c hvk)
  | other _ hs ih => exact step_inv h hu hc ih hs

theorem run_monotone {r0 r : Replica K C} {got : K → Prop} (hr : Run h r0 r got) : r0.shown ≤ r.shown := by
  induction hr with
  | start => exact Nat.le_refl _
  | unit _ _ _ _ _ ih => exact ih
  | other _ hs ih => exact Nat.le_trans ih (step_monotone h hs)

/-- Along a run: the replica shows w or later, or it holds every needed key of w that arrived or is at or below
the version it shows. -/
theorem run_holds (hu : Unique h) (hc : Closed h) (hcs : CollectSafe h) {r0 r : Replica K C} {got : K → Prop}
    {w : Nat} (h0 : Inv h r0) (hpos : r0.shown > 0) (hr : Run h r0 r got) :
    r.shown ≥ w ∨ Holds h w got r := by
  induction hr with
  | start =>
    by_cases hw : r0.shown ≥ w
    · exact Or.inl hw
    · right
      intro k hk hg
      rcases hg with hf | hle
      · exact hf.elim
      · exact holds_start h hu hc hcs h0 hpos (by omega) k hk (Or.inr hle)
  | @unit r got v k c _ _ ih =>
    rcases ih with hw | hh
    · exact Or.inl hw
    · right
      intro k' hk' hg
      by_cases hkk : k' = k
      · subst hkk
        exact ⟨c, by simp⟩
      · have hg' : got k' ∨ h.ver k' ≤ r.shown := by
          rcases hg with (hg | hg) | hg
          · exact Or.inl hg
          · exact absurd hg hkk
          · exact Or.inr hg
        obtain ⟨d, hd⟩ := hh k' hk' hg'
        exact ⟨d, by simp [hkk, hd]⟩
  | @other r r' got hrun hs ih =>
    rcases ih with hw | hh
    · exact Or.inl (Nat.le_trans hw (step_monotone h hs))
    · by_cases hw : r'.shown ≥ w
      · exact Or.inl hw
      · exact Or.inr (holds_step h hu hc hcs (run_inv h hu hc h0 hrun) hh hs (by omega))

/-- From a replica showing a complete frame at version at least b: after any run in which every unit of
`changes(b)` at version w arrived (anything else may arrive or happen in between, in any order), the replica shows
w or later, or frame w is complete (the code shows the newest complete frame it holds, so it shows w or later
once frame w is held too). -/
theorem run_converges (hu : Unique h) (hc : Closed h) (hcs : CollectSafe h) {r0 r : Replica K C}
    {got : K → Prop} {w b : Nat} (h0 : Inv h r0) (hpos : r0.shown > 0) (hb : b ≤ r0.shown)
    (hr : Run h r0 r got) (hall : ∀ k, Needs h w k → h.ver k > b → got k) :
    r.shown ≥ w ∨ Complete h r.store w := by
  rcases run_holds h hu hc hcs h0 hpos hr with hw | hh
  · exact Or.inl hw
  · exact Or.inr (converges h hu hc (run_inv h hu hc h0 hr) hh (Nat.le_trans hb (run_monotone h hr)) hall)

end TermSync

#print axioms TermSync.held_is_history
#print axioms TermSync.exactness
#print axioms TermSync.complete_iff
#print axioms TermSync.collect_of
#print axioms TermSync.collect_sound
#print axioms TermSync.collect_complete
#print axioms TermSync.step_inv
#print axioms TermSync.shows_only_states_the_terminal_had
#print axioms TermSync.new_inv
#print axioms TermSync.step_monotone
#print axioms TermSync.collect_keeps
#print axioms TermSync.holds_step
#print axioms TermSync.holds_start
#print axioms TermSync.converges
#print axioms TermSync.run_inv
#print axioms TermSync.run_monotone
#print axioms TermSync.run_holds
#print axioms TermSync.run_converges
