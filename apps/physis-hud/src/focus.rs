//! Focus state: one selected object surviving lens switches.
//!
//! The HUD renders one world through interchangeable lenses; the focus is
//! orthogonal to the lens. Pure state module (no ratatui), so switching can be
//! unit-tested without a terminal.

use physis_kernel::{EntityId, RelationType};
use physis_query::Snapshot;

/// Lenses a focused object can be viewed through. Order is the cycle order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Lens {
    #[default]
    Graph,
    Relations,
    Deps,
    History,
    Context,
    /// S7: the object's scale — owning crate, lower-scale children, lifted
    /// relations with support, exclusions. An inspection surface; it makes
    /// no claim that scale-aware context compression pays (S6 measured that
    /// it does not — see docs/recon/2026-09-29-scale-context.md).
    Scale,
    /// The semantic lens: the object's relations classified by the *use* the
    /// reader intends, the rows that use excluded and why, and the proof badge
    /// the machine can honestly print. It shows the excluded count beside the
    /// shown count, because a narrowing lens that hides its own narrowing is
    /// indistinguishable from an empty world.
    Semantic,
}

impl Lens {
    /// Every lens, in cycle order.
    ///
    /// The length is asserted against the enum's variant count in a test: a
    /// variant added to the enum but forgotten here would compile cleanly and
    /// then degrade silently, since `next` could never reach it.
    pub const ALL: [Lens; 7] = [
        Lens::Graph,
        Lens::Relations,
        Lens::Deps,
        Lens::History,
        Lens::Context,
        Lens::Scale,
        Lens::Semantic,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Lens::Graph => "graph",
            Lens::Relations => "relations",
            Lens::Deps => "deps",
            Lens::History => "history",
            Lens::Context => "context",
            Lens::Scale => "scale",
            Lens::Semantic => "semantic",
        }
    }

    /// Next lens in the cycle (wraps).
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|l| *l == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

#[cfg(test)]
mod lens_all_is_total {
    use super::Lens;

    /// One entry per enum variant, and no duplicates.
    ///
    /// The existing cycle tests are built from `ALL` itself, so they cannot
    /// detect a variant that is missing from it. This asserts the count
    /// against the variant list independently.
    #[test]
    fn all_lists_every_variant_exactly_once() {
        const VARIANTS: [Lens; 7] = [
            Lens::Graph,
            Lens::Relations,
            Lens::Deps,
            Lens::History,
            Lens::Context,
            Lens::Scale,
            Lens::Semantic,
        ];
        assert_eq!(
            Lens::ALL.len(),
            VARIANTS.len(),
            "Lens::ALL has {} entries but the enum has {} variants — \
             a variant missing from ALL would be unreachable by `l`",
            Lens::ALL.len(),
            VARIANTS.len()
        );
        for v in VARIANTS {
            assert!(Lens::ALL.contains(&v), "{:?} is missing from Lens::ALL", v);
        }
    }

    #[test]
    fn every_lens_is_reachable_by_cycling() {
        // Starting from each lens, one full lap must return home and visit
        // every other lens.
        for start in Lens::ALL {
            let mut cur = start;
            for _ in 0..Lens::ALL.len() {
                cur = cur.next();
            }
            assert_eq!(cur, start, "the lens cycle is not a closed loop");
        }
    }
}

/// Breadcrumb trail for focus navigation (`b` = back).
#[derive(Debug, Clone, Default)]
pub struct FocusState {
    pub current: Option<EntityId>,
    pub lens: Lens,
    trail: Vec<EntityId>,
    /// Places focus has been *away from* and can return to, nearest first.
    /// `back` pushes the current focus here; `forward` pops it. Following a
    /// new object clears it, because the future changed with the present.
    forward: Vec<EntityId>,
}

impl FocusState {
    /// Focus an entity, pushing the previous focus onto the trail.
    pub fn set(&mut self, id: EntityId) {
        if let Some(prev) = self.current.take() {
            if prev != id {
                self.trail.push(prev);
            }
        }
        self.forward.clear();
        self.current = Some(id);
    }

    /// Clear focus (trail kept — `b` can return).
    pub fn clear(&mut self) {
        self.current = None;
    }

    /// Back one step in the trail. Returns true when focus changed.
    ///
    /// The focus being left goes onto the forward stack, so `back` then
    /// `forward` is a round trip rather than a dead end.
    pub fn back(&mut self) -> bool {
        match self.trail.pop() {
            Some(prev) => {
                if let Some(cur) = self.current.take() {
                    self.forward.push(cur);
                }
                self.current = Some(prev);
                true
            }
            None => false,
        }
    }

    /// Forward one step, undoing the last `back`. Returns true when focus
    /// changed. False when there is no future to return to.
    pub fn forward(&mut self) -> bool {
        match self.forward.pop() {
            Some(next) => {
                if let Some(cur) = self.current.take() {
                    self.trail.push(cur);
                }
                self.current = Some(next);
                true
            }
            None => false,
        }
    }

    /// Cycle the lens. The focus is untouched — that is the whole point.
    pub fn cycle_lens(&mut self) -> Lens {
        self.lens = self.lens.next();
        self.lens
    }

    pub fn trail_len(&self) -> usize {
        self.trail.len()
    }

    /// The trail oldest-first: where the user has been, in order.
    pub fn trail(&self) -> &[EntityId] {
        &self.trail
    }

    /// Forward entries nearest-first: where focus could go back to.
    pub fn forward_stack(&self) -> &[EntityId] {
        &self.forward
    }
}

/// Predicates that establish containment, most specific first.
///
/// Matched as *names*, not as an exhaustive enum match, so a relation World 2
/// adds later reaches breadcrumbs through its name without a code change
/// here — and an unknown predicate is simply not a container, which is the
/// honest answer rather than a guess.
const CONTAINING: [&str; 4] = ["DEFINES", "CONTAINS", "WORKS_IN", "EXECUTES"];

/// The object `id` sits inside, if the world says so.
///
/// Preference is by predicate order (a symbol's *file* beats its crate), then
/// by id, so two equally valid parents never make the breadcrumb flap between
/// renders.
pub fn parent_of(snap: &Snapshot, id: &EntityId) -> Option<EntityId> {
    let mut best: Option<(usize, &EntityId)> = None;
    for e in &snap.edges {
        if &e.target != id {
            continue;
        }
        let Some(rank) = CONTAINING.iter().position(|c| *c == e.predicate.as_str()) else {
            continue;
        };
        match best {
            Some((r, prev)) if (r, prev.0.as_str()) <= (rank, e.source.0.as_str()) => {}
            _ => best = Some((rank, &e.source)),
        }
    }
    best.map(|(_, id)| id.clone())
}

/// The containment chain for `id`, root first: the breadcrumb above it.
///
/// Bounded by `max` hops so a world with a containment cycle cannot hang the
/// breadcrumb. A repeated id ends the walk rather than looping, which makes
/// the bound a backstop and not the loop guard.
pub fn breadcrumb_trail(snap: &Snapshot, id: &EntityId, max: usize) -> Vec<EntityId> {
    let mut chain: Vec<EntityId> = Vec::new();
    let mut cur = id.clone();
    while chain.len() < max && !chain.contains(&cur) {
        chain.push(cur.clone());
        match parent_of(snap, &cur) {
            Some(p) => cur = p,
            None => break,
        }
    }
    chain.reverse();
    chain
}

/// `parent_of` with a no-op guard: a symbol with no container stays put rather
/// than clearing focus, and `None` never becomes "no focus".
pub fn focus_parent(focus: &mut FocusState, snap: &Snapshot) -> bool {
    let Some(cur) = focus.current.clone() else {
        return false;
    };
    match parent_of(snap, &cur) {
        Some(p) if p != cur => {
            focus.set(p);
            true
        }
        _ => false,
    }
}

/// How the mission reads about relations: no exhaustive list, only the two
/// predicates that make a breadcrumb mean "inside". Used to prove the shell
/// keeps working when the world grows a relation nobody planned for.
pub fn is_containing(pred: RelationType) -> bool {
    CONTAINING.contains(&pred.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(k: &str) -> EntityId {
        EntityId::new("file", k)
    }

    #[test]
    fn focus_survives_lens_switch() {
        let mut f = FocusState::default();
        f.set(id("a.rs"));
        f.set(id("b.rs"));
        for _ in 0..Lens::ALL.len() {
            f.cycle_lens();
        }
        assert_eq!(
            f.current,
            Some(id("b.rs")),
            "lens cycle must not move focus"
        );
        assert_eq!(f.lens, Lens::Graph, "full cycle returns to first lens");
    }

    #[test]
    fn back_returns_previous_focus() {
        let mut f = FocusState::default();
        f.set(id("a.rs"));
        f.set(id("b.rs"));
        assert!(f.back());
        assert_eq!(f.current, Some(id("a.rs")));
        assert!(f.trail_len() == 0, "trail drained");
    }

    #[test]
    fn clear_keeps_trail_for_back() {
        let mut f = FocusState::default();
        f.set(id("a.rs"));
        f.set(id("b.rs"));
        f.clear();
        assert_eq!(f.current, None);
        assert!(f.back());
        assert_eq!(f.current, Some(id("a.rs")));
    }

    #[test]
    fn set_same_focus_twice_does_not_grow_trail() {
        let mut f = FocusState::default();
        f.set(id("a.rs"));
        f.set(id("a.rs"));
        assert_eq!(f.trail_len(), 0);
    }

    #[test]
    fn lens_cycle_is_total() {
        let mut l = Lens::Graph;
        for _ in 0..14 {
            l = l.next();
        }
        assert_eq!(l, Lens::Graph, "14 steps = 2 full cycles of 7 lenses");
        // Explicit totality: the cycle visits every variant and only those.
        let mut seen = std::collections::BTreeSet::new();
        let mut cur = Lens::Graph;
        for _ in 0..Lens::ALL.len() {
            assert!(seen.insert(cur), "cycle must not repeat before a full turn");
            cur = cur.next();
        }
        assert_eq!(seen.len(), 7, "seven lenses, all reachable");
        assert_eq!(cur, Lens::Graph);
    }

    /// A trail with only backward motion is not navigation. Once focus has
    /// been pushed forward, `back` must be able to return to it.
    #[test]
    fn forward_returns_where_back_came_from() {
        let mut f = FocusState::default();
        f.set(id("a.rs"));
        f.set(id("b.rs"));
        assert!(f.back(), "back moves to a.rs");
        assert_eq!(f.current, Some(id("a.rs")));
        assert!(f.forward(), "forward is available after a back");
        assert_eq!(
            f.current,
            Some(id("b.rs")),
            "forward returns to the object back left"
        );
    }

    #[test]
    fn forward_is_empty_at_the_end_of_history() {
        let mut f = FocusState::default();
        f.set(id("a.rs"));
        assert!(!f.forward(), "nothing to go forward to before any back");
        f.set(id("b.rs"));
        assert!(f.back());
        assert!(f.forward(), "the round trip is available");
        assert!(
            !f.forward(),
            "back then forward returns you to the end of history; there is \
             no further future"
        );
    }

    /// Following a new object invalidates the future: the object the user was
    /// about to return to is no longer the next step from here.
    #[test]
    fn following_clears_the_forward_stack() {
        let mut f = FocusState::default();
        f.set(id("a.rs"));
        f.set(id("b.rs"));
        assert!(f.back());
        assert_eq!(f.forward_stack().len(), 1);
        f.set(id("c.rs"));
        assert!(
            f.forward_stack().is_empty(),
            "a new destination retires the old future"
        );
        assert!(!f.forward(), "and forward must report nothing to do");
    }

    /// back → forward → back must return to the same place twice over; the
    /// stacks are two-sided, not a one-way drain.
    #[test]
    fn back_forward_round_trips_are_stable() {
        let mut f = FocusState::default();
        f.set(id("a.rs"));
        f.set(id("b.rs"));
        f.set(id("c.rs"));
        for _ in 0..2 {
            assert!(f.back());
            assert_eq!(f.current, Some(id("b.rs")));
            assert!(f.forward());
            assert_eq!(f.current, Some(id("c.rs")));
        }
        assert_eq!(f.trail_len(), 2, "the trail neither grew nor drained");
    }

    fn mk(kind: &str, key: &str) -> EntityId {
        EntityId::new(kind, key)
    }

    fn edge(snap: &mut Snapshot, s: EntityId, p: RelationType, t: EntityId) {
        snap.edges.push(physis_kernel::Relation {
            source: s,
            predicate: p,
            target: t,
            confidence: 1.0,
            provenance: vec![],
            derivation: None,
            temporal: physis_kernel::TemporalValidity::permanent(),
        });
    }

    /// The breadcrumb is the spatial claim: what is inside what. The chain
    /// must come back root-first so the renderer can print it left to right.
    #[test]
    fn breadcrumb_walks_containment_root_first() {
        let mut snap = Snapshot::default();
        let crate_id = mk("crate", "physis-runtime");
        let file = mk("file", "src/lib.rs");
        let sym = mk("symbol", "Runtime::write_object");
        edge(
            &mut snap,
            crate_id.clone(),
            RelationType::Contains,
            file.clone(),
        );
        edge(&mut snap, file.clone(), RelationType::Defines, sym.clone());

        let chain = breadcrumb_trail(&snap, &sym, 8);
        assert_eq!(
            chain,
            vec![crate_id, file, sym],
            "root-first: crate, file, symbol"
        );
    }

    /// A symbol's file is a better breadcrumb parent than the crate that also
    /// contains it, so DEFINES outranks CONTAINS. Unstable breadcrumbs are
    /// worse than none.
    #[test]
    fn parent_prefers_the_most_specific_container() {
        let mut snap = Snapshot::default();
        let crate_id = mk("crate", "physis-runtime");
        let file = mk("file", "src/lib.rs");
        let sym = mk("symbol", "f");
        edge(
            &mut snap,
            crate_id.clone(),
            RelationType::Contains,
            sym.clone(),
        );
        edge(&mut snap, file.clone(), RelationType::Defines, sym.clone());
        assert_eq!(parent_of(&snap, &sym), Some(file));
    }

    /// Two equally valid parents must not flap between renders.
    #[test]
    fn parent_is_deterministic_among_equal_parents() {
        let mut snap = Snapshot::default();
        let sym = mk("symbol", "f");
        let a = mk("file", "a.rs");
        let b = mk("file", "b.rs");
        edge(&mut snap, a.clone(), RelationType::Defines, sym.clone());
        edge(&mut snap, b.clone(), RelationType::Defines, sym.clone());
        let first = parent_of(&snap, &sym);
        let second = parent_of(&snap, &sym);
        assert_eq!(first, second, "same answer twice");
        let lowest = if a.0 <= b.0 { a } else { b };
        assert_eq!(first, Some(lowest), "ties resolve by id, not by edge order");
    }

    /// An object with no container, and an unknown predicate, both mean "no
    /// parent" — never a fabricated one.
    #[test]
    fn parent_is_absent_rather_than_guessed() {
        let mut snap = Snapshot::default();
        let orphan = mk("file", "lonely.rs");
        let caller = mk("symbol", "g");
        edge(
            &mut snap,
            caller.clone(),
            RelationType::Calls,
            orphan.clone(),
        );
        assert_eq!(
            parent_of(&snap, &orphan),
            None,
            "CALLS is not containment, so there is no parent"
        );
        let mut f = FocusState::default();
        f.set(orphan.clone());
        assert!(!focus_parent(&mut f, &snap), "an orphan has nowhere to go");
        assert_eq!(
            f.current,
            Some(orphan),
            "and focus stays put rather than clearing"
        );
    }

    /// A containment cycle must not hang the breadcrumb. The walk stops on
    /// the repeat; the bound is only a backstop.
    #[test]
    fn a_containment_cycle_terminates() {
        let mut snap = Snapshot::default();
        let a = mk("dir", "a");
        let b = mk("dir", "b");
        edge(&mut snap, a.clone(), RelationType::Contains, b.clone());
        edge(&mut snap, b.clone(), RelationType::Contains, a.clone());
        let chain = breadcrumb_trail(&snap, &a, 64);
        assert!(
            chain.len() < 64,
            "the cycle ended, it did not run to the bound"
        );
        assert!(chain.contains(&a) && chain.contains(&b));
    }

    /// `focus_parent` moves through the one focus system, so the trail keeps
    /// the object left behind and back still works.
    #[test]
    fn focus_parent_goes_through_the_trail() {
        let mut snap = Snapshot::default();
        let file = mk("file", "src/lib.rs");
        let sym = mk("symbol", "f");
        edge(&mut snap, file.clone(), RelationType::Defines, sym.clone());
        let mut f = FocusState::default();
        f.set(sym.clone());
        assert!(focus_parent(&mut f, &snap));
        assert_eq!(f.current, Some(file));
        assert_eq!(
            f.trail(),
            std::slice::from_ref(&sym),
            "the symbol is still back there"
        );
        assert!(f.back());
        assert_eq!(f.current, Some(sym));
    }

    /// An unknown future predicate is not a container. The shell must not
    /// need a code change to stay correct when the world gains relations.
    #[test]
    fn only_known_predicates_are_containers() {
        assert!(is_containing(RelationType::Defines));
        assert!(is_containing(RelationType::Contains));
        assert!(!is_containing(RelationType::Calls));
        assert!(!is_containing(RelationType::ChangedIn));
    }
}
