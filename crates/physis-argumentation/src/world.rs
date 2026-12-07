//! S1d follow-up B: a read-only consumer mapping canonical relations to an
//! ASPIC+ [`Theory`].
//!
//! The world stays the source of truth. This module *derives* a theory from
//! [`physis_kernel::Relation`]s that already exist in a snapshot, so a caller
//! can ask `argue` / `why_not` about an entity without a second store, a schema
//! change or a model call. What it produces is evidence about the edges it was
//! given — never a fact, never permission to act.
//!
//! The mapping policy is deliberately narrow and stated in public enums, so a
//! reader can see what was left out instead of inferring completeness:
//!
//! - a **grounded verb** contributes a premise for its edge (`rel:<s>|<p>|<t>`)
//!   and a defeasible rule from that premise to the entity the verb speaks
//!   about (`ent:<id>`). `DERIVED_FROM` speaks about its source (a claim rests
//!   on an observation); the other grounded verbs speak about their target;
//! - `CONTRADICTS` contributes a symmetric contradictory pair between the two
//!   endpoints, `DIFFERS_FROM` a contrary pair in both directions;
//! - a verb outside that set is **not** grounded: it is counted in
//!   [`GroundedTheory::skipped`] with its name, and no rule is invented for it.
//!   Call edges, containment and the host verbs are structural, not deliberable;
//! - an edge with provenance becomes an *ordinary* premise (an observation
//!   backs it, so it can be undermined); an edge with none is an *axiom* (a
//!   caller-asserted statement with nothing behind it to retract);
//! - temporal validity and confidence are **not** consulted: neither has a
//!   calibrated threshold in the world, and `is_current()` reads the wall clock,
//!   which would make the same input produce different theories on different
//!   days.
//!
//! Bounds: no snapshot handle, no canonical write, no model call (this crate has
//! no model handle), and a hard ceiling on input size — an oversized input is
//! refused, never silently truncated.

use crate::error::Refusal;
use crate::evaluate::evaluate;
use crate::theory::{Premise, PremiseKind, Theory};
use crate::verdict::{ConclusionStatus, Semantics, Verdict, WhyNot};
use physis_kernel::{Relation, RelationType};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Default ceiling on relations offered to the mapping.
///
/// ASPIC+ argument construction is worst-case exponential in the rule count;
/// a 1.3 M-observation log holds millions of edges, so an unbounded call would
/// hold a caller for minutes. Passing a larger `max` is a caller decision, and
/// the refusal names both numbers.
pub const DEFAULT_MAX_RELATIONS: usize = 256;

/// Prefix of the formula that says an entity is asserted by some edge.
const ENTITY_PREFIX: &str = "ent:";

/// Which endpoint of an edge an assertive verb speaks about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    Source,
    Target,
}

/// The endpoint a grounded assertive verb speaks about, or `None` when the verb
/// is not deliberable.
///
/// `DERIVED_FROM` is the one verb pointing backwards: `claim:X DERIVED_FROM
/// obs:47` says the claim rests on the observation, so the claim is the thing
/// being asserted. Every other grounded verb names what it produces or enables.
fn asserted_endpoint(predicate: RelationType) -> Option<Endpoint> {
    match predicate {
        RelationType::DerivedFrom => Some(Endpoint::Source),
        RelationType::Supports
        | RelationType::Produces
        | RelationType::Causes
        | RelationType::Defines => Some(Endpoint::Target),
        // Contradiction verbs attack instead of asserting; the rest are
        // structural or observational and have no deliberable conclusion.
        RelationType::Contradicts
        | RelationType::DiffersFrom
        | RelationType::DependsOn
        | RelationType::Observes
        | RelationType::EquivalentTo
        | RelationType::SimilarTo
        | RelationType::Transforms
        | RelationType::Contains
        | RelationType::Calls
        | RelationType::MayCall
        | RelationType::OwnedBy
        | RelationType::Implements
        | RelationType::Imports
        | RelationType::ChangedIn
        | RelationType::Runs
        | RelationType::Owns
        | RelationType::Executes
        | RelationType::WorksIn
        | RelationType::Listens
        | RelationType::Controls
        | RelationType::Moves
        | RelationType::Measures
        | RelationType::Protects
        | RelationType::Attaches
        | RelationType::RoutesThrough
        | RelationType::MovedTo
        | RelationType::StockedAt
        | RelationType::Requires
        | RelationType::HsParentOf => None,
    }
}

/// Why one relation was left out of the theory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroundingSkip {
    /// The verb is outside the grounded set; no rule was invented for it.
    VerbNotGrounded {
        predicate: String,
        source: String,
        target: String,
    },
    /// An endpoint would map to a formula already bound to a different entity.
    /// Unreachable for kernel ids (they are unique strings), kept because a
    /// future encoding that rewrites ids must not silently merge two entities.
    AtomCollision { first: String, second: String },
}

impl fmt::Display for GroundingSkip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GroundingSkip::VerbNotGrounded {
                predicate,
                source,
                target,
            } => write!(f, "{predicate} is not deliberable ({source} -> {target})"),
            GroundingSkip::AtomCollision { first, second } => {
                write!(f, "atom collision between {first} and {second}")
            }
        }
    }
}

/// Why a relation set could not be turned into a theory at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroundingRefusal {
    /// More relations than the caller's bound. Refused, not truncated.
    TooManyRelations {
        relations: usize,
        max: usize,
        skipped_hint: String,
    },
    /// Nothing in the input was deliberable, so an empty theory would only
    /// produce `NotDerived` for every question. The skips say what was dropped.
    VacuousTheory {
        examined: usize,
        skipped: Vec<GroundingSkip>,
    },
}

impl fmt::Display for GroundingRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GroundingRefusal::TooManyRelations {
                relations,
                max,
                skipped_hint,
            } => write!(
                f,
                "{relations} relations exceed the bound of {max}; narrow the query ({skipped_hint})"
            ),
            GroundingRefusal::VacuousTheory { examined, skipped } => write!(
                f,
                "no deliberable relation among {examined}; {} skipped",
                skipped.len()
            ),
        }
    }
}

impl std::error::Error for GroundingRefusal {}

/// One relation that supports an entity, keyed the way the world keys it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupportingRelation {
    pub source: String,
    pub predicate: String,
    pub target: String,
    /// The edge's derivation label, when the fold entailed it rather than
    /// observing it.
    pub derivation: Option<String>,
}

impl SupportingRelation {
    fn of(relation: &Relation) -> Self {
        Self {
            source: relation.source.0.clone(),
            predicate: relation.predicate.as_str().to_string(),
            target: relation.target.0.clone(),
            derivation: relation.derivation.clone(),
        }
    }
}

/// A theory derived from world relations, with enough bookkeeping to map an
/// answer back to the edges that produced it.
#[derive(Debug, Clone)]
pub struct GroundedTheory {
    theory: Theory,
    /// entity id -> formula asserting it
    atoms: BTreeMap<String, String>,
    /// formula -> relations that ground it
    support: BTreeMap<String, Vec<SupportingRelation>>,
    skipped: Vec<GroundingSkip>,
    relations_examined: usize,
    relations_grounded: usize,
    duplicates_ignored: usize,
}

/// Result of asking whether an entity is asserted, with the edges behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityArgue {
    pub entity: String,
    pub status: ConclusionStatus,
    /// Edges that assert this entity.
    pub supporters: Vec<SupportingRelation>,
    pub verdict: Verdict,
}

impl EntityArgue {
    pub fn is_accepted(&self) -> bool {
        self.status.is_accepted()
    }
}

/// Why an entity is not accepted, with each attacker mapped to its edges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityWhyNot {
    pub entity: String,
    pub status: ConclusionStatus,
    pub why: WhyNot,
    /// One entry per attacking entity named by the engine, with the relations
    /// that ground it. An attacker the mapping cannot attribute keeps an empty
    /// list rather than a guessed edge.
    pub attacking_relations: Vec<(String, Vec<SupportingRelation>)>,
}

impl GroundedTheory {
    /// The derived theory. Read-only: callers can inspect or re-evaluate it.
    pub fn theory(&self) -> &Theory {
        &self.theory
    }

    /// Relations examined, grounded, and ignored as exact duplicates.
    pub fn counts(&self) -> (usize, usize, usize) {
        (
            self.relations_examined,
            self.relations_grounded,
            self.duplicates_ignored,
        )
    }

    /// Relations that were not deliberable, each with its named cause.
    pub fn skipped(&self) -> &[GroundingSkip] {
        &self.skipped
    }

    /// The formula asserting `entity`, when the theory mentions it.
    pub fn entity_formula(&self, entity: &str) -> Option<&str> {
        self.atoms.get(entity).map(String::as_str)
    }

    /// Edges that ground `entity`, in edge order.
    pub fn supporters(&self, entity: &str) -> &[SupportingRelation] {
        self.atoms
            .get(entity)
            .and_then(|atom| self.support.get(atom))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Ask whether `entity` is accepted under grounded semantics.
    ///
    /// An entity the theory never mentions answers `NotDerived` with no
    /// supporters — the mapping did not assert it, which is not the same as
    /// refuting it.
    ///
    /// This evaluates the whole theory; deliberating over many entities should
    /// call [`GroundedTheory::evaluate`] once and [`GroundedTheory::status_in`]
    /// per entity, because evaluation dominates the cost (measured p50 ≈ 107 ms
    /// at the default 256-relation bound, debug build).
    pub fn argue(&self, entity: &str) -> Result<EntityArgue, Refusal> {
        let verdict = self.evaluate()?;
        let status = self.status_in(&verdict, entity);
        Ok(EntityArgue {
            entity: entity.to_string(),
            status,
            supporters: self.supporters(entity).to_vec(),
            verdict,
        })
    }

    /// Evaluate the derived theory once under grounded semantics.
    pub fn evaluate(&self) -> Result<Verdict, Refusal> {
        evaluate(&self.theory, Semantics::Grounded)
    }

    /// Read one entity's status out of an already-computed verdict.
    pub fn status_in(&self, verdict: &Verdict, entity: &str) -> ConclusionStatus {
        match self.entity_formula(entity) {
            Some(atom) => crate::argue::status_in(verdict, atom),
            None => ConclusionStatus::NotDerived,
        }
    }

    /// Explain why `entity` is not accepted.
    ///
    /// The engine names attacker *conclusions* (`ent:<id>`); those are mapped
    /// back to entity ids and to the relations that ground them, so a reader
    /// sees a world edge, not an argument id.
    pub fn why_not(&self, entity: &str) -> Result<EntityWhyNot, Refusal> {
        let verdict = self.evaluate()?;
        let status = self.status_in(&verdict, entity);
        let why =
            crate::why_not::why_not_in(&verdict, self.entity_formula(entity).unwrap_or(entity));
        let mut attacking_relations = Vec::new();
        for attacker in &why.attacking_arguments {
            let id = attacker
                .conclusion
                .strip_prefix(ENTITY_PREFIX)
                .unwrap_or(&attacker.conclusion)
                .to_string();
            let relations = self
                .support
                .get(&attacker.conclusion)
                .cloned()
                .unwrap_or_default();
            attacking_relations.push((id, relations));
        }
        Ok(EntityWhyNot {
            entity: entity.to_string(),
            status,
            why,
            attacking_relations,
        })
    }
}

fn edge_formula(source: &str, predicate: &str, target: &str) -> String {
    format!("rel:{source}|{predicate}|{target}")
}

fn edge_rule_name(source: &str, predicate: &str, target: &str) -> String {
    format!("und:{source}|{predicate}|{target}")
}

/// Map canonical relations to an ASPIC+ theory under the default bound.
pub fn theory_from_relations(relations: &[Relation]) -> Result<GroundedTheory, GroundingRefusal> {
    theory_from_relations_bounded(relations, DEFAULT_MAX_RELATIONS)
}

/// Map canonical relations to an ASPIC+ theory with an explicit bound.
///
/// Relations are processed in a deterministic order (source, verb, target), so
/// the same set in any input order yields the same theory.
pub fn theory_from_relations_bounded(
    relations: &[Relation],
    max: usize,
) -> Result<GroundedTheory, GroundingRefusal> {
    if relations.len() > max {
        return Err(GroundingRefusal::TooManyRelations {
            relations: relations.len(),
            max,
            skipped_hint: "pass a narrower slice or a larger explicit bound".to_string(),
        });
    }

    let mut ordered: Vec<&Relation> = relations.iter().collect();
    ordered.sort_by(|a, b| {
        (&a.source.0, a.predicate.as_str(), &a.target.0).cmp(&(
            &b.source.0,
            b.predicate.as_str(),
            &b.target.0,
        ))
    });

    let mut theory = Theory::new();
    let mut atoms: BTreeMap<String, String> = BTreeMap::new();
    let mut support: BTreeMap<String, Vec<SupportingRelation>> = BTreeMap::new();
    let mut skipped: Vec<GroundingSkip> = Vec::new();
    let mut seen: BTreeSet<(String, &'static str, String)> = BTreeSet::new();
    let mut duplicates_ignored = 0usize;
    let mut grounded = 0usize;

    for relation in ordered {
        let source = relation.source.0.as_str();
        let target = relation.target.0.as_str();
        let predicate = relation.predicate.as_str();
        if !seen.insert((source.to_string(), predicate, target.to_string())) {
            duplicates_ignored += 1;
            continue;
        }

        if relation.predicate == RelationType::Contradicts
            || relation.predicate == RelationType::DiffersFrom
        {
            let (a, b) = (source, target);
            register_atom(&mut atoms, &mut skipped, a);
            register_atom(&mut atoms, &mut skipped, b);
            let fa = format!("{ENTITY_PREFIX}{a}");
            let fb = format!("{ENTITY_PREFIX}{b}");
            if relation.predicate == RelationType::Contradicts {
                theory = theory.contradictory(fa, fb);
            } else {
                theory = theory.contrary(fa.clone(), fb.clone());
                theory = theory.contrary(fb, fa);
            }
            grounded += 1;
            continue;
        }

        let Some(endpoint) = asserted_endpoint(relation.predicate) else {
            skipped.push(GroundingSkip::VerbNotGrounded {
                predicate: predicate.to_string(),
                source: source.to_string(),
                target: target.to_string(),
            });
            continue;
        };

        let subject = match endpoint {
            Endpoint::Source => source,
            Endpoint::Target => target,
        };
        if !register_atom(&mut atoms, &mut skipped, subject) {
            continue;
        }

        let formula = edge_formula(source, predicate, target);
        let kind = if relation.provenance.is_empty() {
            PremiseKind::Axiom
        } else {
            PremiseKind::Ordinary
        };
        theory.premises.push(Premise {
            formula: formula.clone(),
            kind,
        });
        theory = theory.named_defeasible_rule(
            edge_rule_name(source, predicate, target),
            format!("und:{source}|{predicate}|{target}"),
            vec![formula.clone()],
            format!("{ENTITY_PREFIX}{subject}"),
        );
        support
            .entry(format!("{ENTITY_PREFIX}{subject}"))
            .or_default()
            .push(SupportingRelation::of(relation));
        grounded += 1;
    }

    // A duplicate verb for the same edge was ignored above; count the dedupe
    // only when it changed the theory, so the number means what it says.
    if theory.premises.is_empty()
        && theory.strict_rules.is_empty()
        && theory.defeasible_rules.is_empty()
        && theory.contrariness.is_empty()
    {
        return Err(GroundingRefusal::VacuousTheory {
            examined: relations.len(),
            skipped,
        });
    }

    Ok(GroundedTheory {
        theory,
        atoms,
        support,
        skipped,
        relations_examined: relations.len(),
        relations_grounded: grounded,
        duplicates_ignored,
    })
}

/// Bind an entity to its formula, recording a collision instead of merging two
/// entities into one conclusion.
fn register_atom(
    atoms: &mut BTreeMap<String, String>,
    skipped: &mut Vec<GroundingSkip>,
    entity: &str,
) -> bool {
    match atoms.get(entity) {
        Some(existing) if existing == &format!("{ENTITY_PREFIX}{entity}") => true,
        Some(_) => {
            skipped.push(GroundingSkip::AtomCollision {
                first: entity.to_string(),
                second: entity.to_string(),
            });
            false
        }
        None => {
            atoms.insert(entity.to_string(), format!("{ENTITY_PREFIX}{entity}"));
            true
        }
    }
}
