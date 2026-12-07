//! Relations + temporal validity.
//!
//! Salvage provenance: `physis-core` `src/relation.rs` (RelationType,
//! TypedEdge, epistemic/causal/procedural classes) + `src/temporal.rs`
//! (valid_from/until + expired_at three-leg reads). Trimmed to the kernel
//! subset; ontology-specific variants stay in projections.
//! Receipts: `migrations/receipts/relation.yaml`, `temporal_validity.yaml`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ids::EntityId;

/// Kernel relation verbs. Interpretations (ontology labels) live above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RelationType {
    DependsOn,
    Produces,
    DerivedFrom,
    Observes,
    Supports,
    Contradicts,
    /// a → b: the two are interchangeable in the modelled use. Only ever
    /// emitted with evidence in `provenance`; an unexamined pair is silence.
    EquivalentTo,
    /// a → b: the two are not interchangeable, and the evidence says why (a
    /// counterexample seq, a differing signature, a reversed claim).
    DiffersFrom,
    /// a → b: closer than different, weaker than equivalent. This is an
    /// *interpretation* (lexical or embedding distance) and must stay labelled
    /// as one: it is never promoted to [`RelationType::EquivalentTo`].
    SimilarTo,
    /// a → b: applying a yields b (a rewrite, a migration, a passage restated).
    Transforms,
    /// a → b: b would not be observed without a. Weaker than `Produces`
    /// (which names an output) and stronger than `DependsOn` (which names a
    /// requirement): the edge a causal claim needs, still evidence-carrying.
    Causes,
    Contains,
    Defines,
    /// symbol → symbol it calls/invokes.
    Calls,
    /// symbol → a real symbol it *might* call. Emitted only when resolution is
    /// genuinely ambiguous — two or more real candidates survive. Never
    /// promoted to [`RelationType::Calls`] silently: a wrong call edge is
    /// reported to an agent as fact, a `MAY_CALL` edge is labelled as a
    /// candidate, and the observation log keeps the record of the call site
    /// either way.
    MayCall,
    /// type → method it owns (`impl Type { fn m }`). Structural, not inferred:
    /// emitted from a parsed impl block, and what world-level call resolution
    /// reads to bind `receiver.method()` to a real definition.
    OwnedBy,
    /// symbol → trait/impl it implements (e.g. type → trait).
    Implements,
    /// file → module path it imports (a `use` statement).
    Imports,
    /// file/symbol → commit that last touched it.
    ChangedIn,
    /// machine → service/process it is currently running (host adapter, H0).
    /// A statement about observed state, not a permanent fact.
    Runs,
    /// service → process it spawned, per cgroup evidence (host adapter).
    /// Emitted only when the cgroup names the unit; never guessed.
    Owns,
    /// process → executable file it is running (readlink /proc/<pid>/exe).
    Executes,
    /// process → working directory (readlink /proc/<pid>/cwd, when readable).
    WorksIn,
    /// process → listening socket, per /proc/<pid>/fd ↔ /proc/net inode match.
    /// Absent when attribution is not observable (permissions), never guessed.
    Listens,
    /// controller → component it drives (Moonraker/Klipper: mcu → stepper).
    /// Emitted only when the source (config declaration or API) asserts
    /// the control path, never inferred from naming.
    Controls,
    /// actuator → degree of freedom it moves (stepper → axis). Derived from
    /// the declared kinematics table, one row per (kinematics, section).
    Moves,
    /// sensor → quantity or component it measures (temperature_sensor → heater).
    Measures,
    /// sensor/limit → component whose unsafe state it guards. Emitted only
    /// when the source declares the protective wiring.
    Protects,
    /// machine → network interface it carries. Emitted only when the adapter
    /// reads the interface off the machine it observed; never inferred from
    /// naming or address shape.
    Attaches,
    /// machine → interface its traffic leaves through, per the routing table.
    /// A statement about observed configuration, not a permanent fact.
    RoutesThrough,
    /// item → location it was moved to (logistics). Emitted only when a
    /// source (WMS, scan, receipt) asserts the movement, never inferred.
    MovedTo,
    /// location → item stocked there (logistics). The inverse of `MovedTo`,
    /// kept distinct so a reader can ask either direction without guessing.
    StockedAt,
    /// job → item it needs to proceed (cross-domain: moonraker job →
    /// logistics item). Emitted only when a source asserts the requirement;
    /// never inferred from co-observation. Approved by the operator
    /// 2026-11-16 (RAU packet 6: the requirement bridge was inexpressible).
    Requires,
    /// Parent commodity code → child code, declared by a Comtrade HS row.
    HsParentOf,
}

impl RelationType {
    pub fn as_str(&self) -> &'static str {
        match self {
            RelationType::DependsOn => "DEPENDS_ON",
            RelationType::Produces => "PRODUCES",
            RelationType::DerivedFrom => "DERIVED_FROM",
            RelationType::Observes => "OBSERVES",
            RelationType::Supports => "SUPPORTS",
            RelationType::Contradicts => "CONTRADICTS",
            RelationType::EquivalentTo => "EQUIVALENT_TO",
            RelationType::DiffersFrom => "DIFFERS_FROM",
            RelationType::SimilarTo => "SIMILAR_TO",
            RelationType::Transforms => "TRANSFORMS",
            RelationType::Causes => "CAUSES",
            RelationType::Contains => "CONTAINS",
            RelationType::Defines => "DEFINES",
            RelationType::Calls => "CALLS",
            RelationType::MayCall => "MAY_CALL",
            RelationType::OwnedBy => "OWNED_BY",
            RelationType::Implements => "IMPLEMENTS",
            RelationType::Imports => "IMPORTS",
            RelationType::ChangedIn => "CHANGED_IN",
            RelationType::Runs => "RUNS",
            RelationType::Owns => "OWNS",
            RelationType::Executes => "EXECUTES",
            RelationType::WorksIn => "WORKS_IN",
            RelationType::Listens => "LISTENS",
            RelationType::Controls => "CONTROLS",
            RelationType::Moves => "MOVES",
            RelationType::Measures => "MEASURES",
            RelationType::Protects => "PROTECTS",
            RelationType::Attaches => "ATTACHES",
            RelationType::RoutesThrough => "ROUTES_THROUGH",
            RelationType::MovedTo => "MOVED_TO",
            RelationType::StockedAt => "STOCKED_AT",
            RelationType::Requires => "REQUIRES",
            RelationType::HsParentOf => "HS_PARENT_OF",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_uppercase().as_str() {
            "DEPENDS_ON" | "DEPENDS" => Some(RelationType::DependsOn),
            "PRODUCES" => Some(RelationType::Produces),
            "DERIVED_FROM" | "DERIVED" => Some(RelationType::DerivedFrom),
            "OBSERVES" => Some(RelationType::Observes),
            "SUPPORTS" => Some(RelationType::Supports),
            "CONTRADICTS" => Some(RelationType::Contradicts),
            "EQUIVALENT_TO" | "EQUIVALENT" => Some(RelationType::EquivalentTo),
            "DIFFERS_FROM" | "DIFFERS" => Some(RelationType::DiffersFrom),
            "SIMILAR_TO" | "SIMILAR" => Some(RelationType::SimilarTo),
            "TRANSFORMS" | "TRANSFORMED_INTO" => Some(RelationType::Transforms),
            "CAUSES" | "CAUSED" => Some(RelationType::Causes),
            "CONTAINS" => Some(RelationType::Contains),
            "DEFINES" => Some(RelationType::Defines),
            "CALLS" => Some(RelationType::Calls),
            "MAY_CALL" | "MAYCALL" => Some(RelationType::MayCall),
            "OWNED_BY" | "OWNEDBY" => Some(RelationType::OwnedBy),
            "IMPLEMENTS" => Some(RelationType::Implements),
            "IMPORTS" => Some(RelationType::Imports),
            "CHANGED_IN" => Some(RelationType::ChangedIn),
            "RUNS" => Some(RelationType::Runs),
            "OWNS" => Some(RelationType::Owns),
            "EXECUTES" => Some(RelationType::Executes),
            "WORKS_IN" => Some(RelationType::WorksIn),
            "LISTENS" => Some(RelationType::Listens),
            "CONTROLS" => Some(RelationType::Controls),
            "MOVES" => Some(RelationType::Moves),
            "MEASURES" => Some(RelationType::Measures),
            "PROTECTS" => Some(RelationType::Protects),
            "ATTACHES" => Some(RelationType::Attaches),
            "ROUTES_THROUGH" => Some(RelationType::RoutesThrough),
            "MOVED_TO" | "MOVED" => Some(RelationType::MovedTo),
            "STOCKED_AT" | "STOCKED" => Some(RelationType::StockedAt),
            "REQUIRES" | "REQUIRE" => Some(RelationType::Requires),
            "HS_PARENT_OF" => Some(RelationType::HsParentOf),
            _ => None,
        }
    }

    /// Every verb, in declaration order. Tests assert that `parse`/`as_str`
    /// round-trip over this list, so a new variant cannot be added without
    /// teaching both directions its name.
    pub const ALL: [RelationType; 34] = [
        RelationType::DependsOn,
        RelationType::Produces,
        RelationType::DerivedFrom,
        RelationType::Observes,
        RelationType::Supports,
        RelationType::Contradicts,
        RelationType::EquivalentTo,
        RelationType::DiffersFrom,
        RelationType::SimilarTo,
        RelationType::Transforms,
        RelationType::Causes,
        RelationType::Contains,
        RelationType::Defines,
        RelationType::Calls,
        RelationType::MayCall,
        RelationType::OwnedBy,
        RelationType::Implements,
        RelationType::Imports,
        RelationType::ChangedIn,
        RelationType::Runs,
        RelationType::Owns,
        RelationType::Executes,
        RelationType::WorksIn,
        RelationType::Listens,
        RelationType::Controls,
        RelationType::Moves,
        RelationType::Measures,
        RelationType::Protects,
        RelationType::Attaches,
        RelationType::RoutesThrough,
        RelationType::MovedTo,
        RelationType::StockedAt,
        RelationType::Requires,
        RelationType::HsParentOf,
    ];

    /// The measured shape lanes for each verb, as `(from kind, to kind)` pairs
    /// of the [`EntityId`] identity (`file:f.rs` is kind `file`). Measured over
    /// this repository's whole derived graph — 406,277 edges collapse into
    /// exactly 23 lanes, so the table is evidence, not theory, and the world
    /// invariant over the real store proves no lane was lost. A verb with no
    /// measured emitter stays `&[]`: like an unparseable verb it derives no
    /// edge, and declaring its real lane is a measured change, not a guess.
    pub fn lanes(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::ChangedIn => &[("file", "commit"), ("file", "delta")],
            Self::Defines => &[("file", "document"), ("file", "symbol")],
            Self::Calls | Self::MayCall => &[("symbol", "symbol")],
            Self::Imports => &[("file", "symbol"), ("file", "package"), ("file", "file")],
            Self::DerivedFrom => &[
                ("test", "file"),
                ("verdict", "hypothesis"),
                ("proof", "proposition"),
                ("claim", "concept"),
            ],
            Self::Contains => &[
                ("language-source", "proposition"),
                ("language-source", "proof"),
                ("workspace", "window"),
            ],
            Self::Contradicts => &[("proposition", "proposition"), ("evidence", "hypothesis")],
            Self::Observes => &[("claim", "concept")],
            Self::OwnedBy | Self::Implements => &[("symbol", "symbol")],
            Self::DependsOn => &[("package", "dep")],
            Self::Supports => &[("evidence", "hypothesis")],
            Self::Produces => &[
                ("adapter", "delta"),
                ("proof", "proposition"),
                // Development pipeline (scripts/integrate.py merge rows,
                // autodev.md P1): a merged dev card produced its merge commit.
                // Measured emitter: five DEV: rows in the world naming real
                // shas; the fold derives both endpoints from the body.
                ("card", "commit"),
            ],
            // Host/desktop/machine/logistics lanes: admitted because real adapters
            // emit these typed rel| observations; admission is still unified and
            // ontology checks remain inspectable.
            Self::Runs => &[
                ("machine", "process"),
                ("machine", "service"),
                ("printer", "job"),
            ],
            Self::Owns => &[
                ("service", "process"),
                ("app", "window"),
                ("process", "window"),
            ],
            Self::WorksIn => &[("process", "dir")],
            Self::Executes => &[("process", "file")],
            Self::Listens => &[("process", "socket")],
            Self::Attaches => &[("machine", "iface")],
            Self::RoutesThrough => &[("route", "iface")],
            Self::Controls => &[
                ("mcu", "stepper"),
                ("mcu", "heater"),
                ("mcu", "sensor"),
                ("mcu", "object"),
                ("stepper", "stepper"),
            ],
            Self::Moves => &[("stepper", "axis"), ("stepper", "object")],
            Self::Measures => &[("sensor", "heater"), ("sensor", "object")],
            Self::Protects => &[("sensor", "heater"), ("sensor", "object")],
            Self::MovedTo => &[("item", "location")],
            Self::StockedAt => &[("location", "item")],
            Self::Requires => &[("job", "item")],
            Self::HsParentOf => &[("ext", "ext")],
            // Interpretation/epistemic verbs with no measured emitter yet:
            // the refusal is the honest state until a real edge exists.
            Self::EquivalentTo
            | Self::DiffersFrom
            | Self::SimilarTo
            | Self::Transforms
            | Self::Causes => &[],
        }
    }

    /// Whether a `(from, to)` claim has the shape of at least one measured
    /// lane for this verb. The kind of a bare id (no `:`) is the empty string,
    /// which no lane shares, so a malformed identity is refused — a triple is
    /// only as checkable as both of its ends are.
    pub fn allows_lane(&self, from_id: &str, to_id: &str) -> bool {
        self.lanes().contains(&(id_kind(from_id), id_kind(to_id)))
    }
}

/// The kind split exactly as [`EntityId::kind`] computes it: the part before
/// the first `:`, or the whole bare id.
fn id_kind(id: &str) -> &str {
    id.split_once(':').map(|(k, _)| k).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_lanes_accept_the_real_graph_and_refuse_wrong_shapes() {
        // Every lane in this repo's measured graph acceptance, one sample each.
        assert!(RelationType::ChangedIn.allows_lane("file:f.rs", "commit:abc"));
        assert!(RelationType::ChangedIn.allows_lane("file:f.rs", "delta:x"));
        assert!(RelationType::Defines.allows_lane("file:lib.rs", "symbol:main::run"));
        assert!(RelationType::Calls.allows_lane("symbol:f::a", "symbol:f::b"));
        assert!(RelationType::MayCall.allows_lane("symbol:f::a", "symbol:f::b"));
        assert!(RelationType::Imports.allows_lane("file:lib.rs", "package:serde"));
        assert!(RelationType::DerivedFrom.allows_lane("test:f::t", "file:f.rs"));
        assert!(RelationType::Supports.allows_lane("evidence:e", "hypothesis:h"));

        // Adapter-emitted domain lanes are admitted through the same gate.
        assert!(RelationType::Controls.allows_lane("mcu:k1", "stepper:a"));
        assert!(RelationType::Moves.allows_lane("stepper:a", "axis:x"));
        assert!(RelationType::WorksIn.allows_lane("process:m:b:1", "dir:/repo"));
        assert!(RelationType::StockedAt.allows_lane("location:wh", "item:bolt"));
        assert!(RelationType::Requires.allows_lane("job:print:1", "item:spool-42"));

        // A wrong shape is refused, including a verb that is real.
        assert!(!RelationType::Calls.allows_lane("file:a.rs", "file:b.rs"));
        assert!(!RelationType::DependsOn.allows_lane("symbol:a", "symbol:b"));
        assert!(!RelationType::ChangedIn.allows_lane("file:f.rs", "symbol:x"));
        assert!(!RelationType::Controls.allows_lane("file:a.rs", "file:b.rs"));
        assert!(!RelationType::MovedTo.allows_lane("location:wh", "item:bolt"));
        // REQUIRES is job -> item only; the reverse or any other shape is refused.
        assert!(!RelationType::Requires.allows_lane("item:spool-42", "job:print:1"));
        assert!(!RelationType::Requires.allows_lane("file:a.rs", "item:bolt"));

        // Bare identities carry no kind, so no lane can accept them.
        assert!(!RelationType::Calls.allows_lane("bare", "symbol:b"));

        // No measured emitter yet: the honest refusal.
        assert!(!RelationType::SimilarTo.allows_lane("symbol:a", "symbol:b"));

        // Every declared verb answers; completeness is the exhaustive match.
        for verb in RelationType::ALL {
            let _ = verb.lanes();
        }
    }

    #[test]
    fn the_dev_pipeline_lane_is_measured_and_shape_checked() {
        // autodev.md P1: scripts/integrate.py merge rows name the commit a
        // merged dev card produced; the fold derives both endpoints. The lane
        // is card -> commit only: the reverse and every other shape refuse.
        assert!(RelationType::Produces.allows_lane("card:dev-x", "commit:75cd205d5"));
        assert!(!RelationType::Produces.allows_lane("commit:75cd205d5", "card:dev-x"));
        assert!(!RelationType::Produces.allows_lane("card:dev-x", "card:dev-y"));
        assert!(!RelationType::Produces.allows_lane("gate:fmt", "commit:75cd205d5"));
    }

    #[test]
    fn every_verb_round_trips_through_its_name() {
        for verb in RelationType::ALL {
            let name = verb.as_str();
            assert_eq!(
                RelationType::parse(name),
                Some(verb),
                "{name} does not parse back to its own verb"
            );
            assert_eq!(
                RelationType::parse(&name.to_ascii_lowercase()),
                Some(verb),
                "{name} must parse case-insensitively (the HUD filter and the \
                 host adapters both feed bare lowercase text)"
            );
        }
    }

    #[test]
    fn verb_names_are_unique() {
        let mut names: Vec<&str> = RelationType::ALL.iter().map(|v| v.as_str()).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "two verbs share one name: {names:?}");
    }

    #[test]
    fn unknown_verb_is_not_guessed() {
        assert_eq!(RelationType::parse(""), None);
        assert_eq!(RelationType::parse("SEMANTIC"), None);
    }

    /// The interpretive verbs are the ones this engine can lie with, so their
    /// names must say what they are: a similarity is not an equivalence.
    #[test]
    fn interpretation_verbs_keep_their_own_names() {
        assert_eq!(RelationType::SimilarTo.as_str(), "SIMILAR_TO");
        assert_eq!(RelationType::EquivalentTo.as_str(), "EQUIVALENT_TO");
        assert_ne!(
            RelationType::parse("SIMILAR_TO"),
            RelationType::parse("EQUIVALENT_TO"),
            "similarity must not alias equivalence"
        );
    }

    // ── confidence_from ──────────────────────────────────────────────────────

    #[test]
    fn asserted_edge_stays_confidence_one() {
        let c = Relation::confidence_from(&[], None, None);
        assert!(
            (c - 1.0).abs() < 1e-6,
            "asserted edge must score 1.0, got {c}"
        );
    }

    #[test]
    fn observed_edge_stays_confidence_one() {
        let c = Relation::confidence_from(&[42], None, None);
        assert!(
            (c - 1.0).abs() < 1e-6,
            "observed edge must score 1.0, got {c}"
        );
    }

    #[test]
    fn derived_edge_decays_from_parent_confidence() {
        let c = Relation::confidence_from(
            &[1, 2, 3],
            Some("transitive closure of CALLS"),
            Some(&[1.0, 1.0]),
        );
        assert!(
            (c - 0.55).abs() < 1e-6,
            "derived edge from full-confidence parents must score 0.55, got {c}"
        );
    }

    #[test]
    fn derived_edge_uses_weakest_link() {
        let c = Relation::confidence_from(
            &[1, 2],
            Some("owl entailment of SUPPORTS"),
            Some(&[1.0, 0.55]),
        );
        let expected: f32 = (0.55f32 * 0.55f32).clamp(0.0, 0.7);
        assert!(
            (c - expected).abs() < 1e-6,
            "derived edge must use weakest-link: expected {expected}, got {c}"
        );
    }

    #[test]
    fn derived_edge_clamps_at_seven_ten() {
        let c = Relation::confidence_from(&[1], Some("transitive closure of CALLS"), Some(&[2.0]));
        assert!(
            c <= 0.7 + 1e-6,
            "derived confidence must clamp at 0.7, got {c}"
        );
        assert!(
            (c - 0.7).abs() < 1e-6,
            "derived from >1.0 parent must clamp to exactly 0.7, got {c}"
        );
    }

    #[test]
    fn derived_edge_with_no_parents_stays_decayed_from_one() {
        let c = Relation::confidence_from(&[99], Some("owl entailment of SUPPORTS"), None);
        assert!(
            (c - 0.55).abs() < 1e-6,
            "derived edge with no resolvable parents must score 0.55, got {c}"
        );
    }
}

/// When a statement is true (claim legs) + when the record was superseded
/// (system leg `expired_at`). History keeps old records; the validity
/// surface does not.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemporalValidity {
    pub valid_from: Option<DateTime<Utc>>,
    pub valid_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired_at: Option<DateTime<Utc>>,
}

impl TemporalValidity {
    pub fn permanent() -> Self {
        Self {
            valid_from: None,
            valid_until: None,
            trigger: None,
            expired_at: None,
        }
    }
    pub fn is_valid_at(&self, when: DateTime<Utc>) -> bool {
        if let Some(f) = self.valid_from {
            if when < f {
                return false;
            }
        }
        if let Some(u) = self.valid_until {
            if when >= u {
                return false;
            }
        }
        if let Some(e) = self.expired_at {
            if when >= e {
                return false;
            }
        }
        true
    }
    pub fn is_current(&self) -> bool {
        self.is_valid_at(Utc::now())
    }
}

/// A typed edge between entities, with confidence and provenance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Relation {
    pub source: EntityId,
    pub predicate: RelationType,
    pub target: EntityId,
    pub confidence: f32,
    #[serde(default)]
    pub provenance: Vec<u64>,
    /// Which declaration or rule produced this edge when it was entailed
    /// rather than asserted (e.g. the transitive closure of a declared
    /// transitive verb). `None` for observation-backed edges; derivation is
    /// never invented for an edge nothing derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derivation: Option<String>,
    pub temporal: TemporalValidity,
}

impl Relation {
    /// Compute the confidence for a relation from its provenance and derivation.
    ///
    /// The formula follows the clamped-decay pattern used by the field mapper
    /// (`physis-field` `mapping.rs`): asserted and directly-observed edges
    /// score 1.0; a derived edge takes the minimum (weakest-link) confidence
    /// of its provenance parents times a 0.55 decay, clamped into [0.0, 0.7].
    ///
    /// Asserts stay 1.0: an empty provenance with no derivation is a
    /// caller-asserted fact, not something the engine derived, so it carries
    /// full confidence as an assertion, not as evidence.
    ///
    /// Directly-observed edges (non-empty provenance, no derivation) also
    /// score 1.0: each provenance seq names an observation the world
    /// recorded directly, and a single direct observation is full confidence.
    ///
    /// Derived edges (derivation is `Some`) score the decay of their weakest
    /// parent. At the fold, parent confidence is looked up from the existing
    /// edges by provenance seq; this method takes the already-computed parent
    /// confidences as `parent_confidences` so it can be called both at
    /// emission time (no parents yet → 1.0) and after merge/closure (parents
    /// available → decayed).
    pub fn confidence_from(
        _provenance: &[u64],
        derivation: Option<&str>,
        parent_confidences: Option<&[f32]>,
    ) -> f32 {
        if derivation.is_none() {
            // Asserted or directly observed: full confidence.
            return 1.0;
        }
        // Derived: weakest-link of parent confidences, decayed and clamped.
        let min_parent = match parent_confidences {
            Some(parents) if !parents.is_empty() => {
                parents.iter().cloned().fold(f32::MAX, f32::min)
            }
            _ => 1.0,
        };
        // Clamped-decay pattern: (0.55 * parent).clamp(0.0, 0.7).
        // Mirrors physis-field::mapping::infer confidence decay.
        (0.55 * min_parent).clamp(0.0, 0.7)
    }

    pub fn key(&self) -> String {
        format!(
            "{}|{}|{}",
            self.source.0,
            self.predicate.as_str(),
            self.target.0
        )
    }
}
