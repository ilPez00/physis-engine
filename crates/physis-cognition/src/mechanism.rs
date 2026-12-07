//! Mechanisms: cross-domain structural signatures over cognitive primitives.
//!
//! A [`CogPrimitive`](crate::CogPrimitive) is an executable capability over
//! one world graph. A [`Mechanism`] is one level up: the relational pattern
//! several primitives compose to enact, stated without domain nouns — roles,
//! relations between them, and the quantities that must stay dimensionally
//! coherent for the pattern to mean anything. `conserved_flow` is the same
//! signature in a token bucket, a chemical reactor and an electric circuit;
//! what changes per domain is the binding (role → entity) and the units.
//!
//! Two laws, both executable rather than comments (mirroring `structural`):
//!
//! - **A transfer verdict proposes, never authorizes.**
//!   [`TransferStatus::authorizes_action`] is always `false`. Analogy is
//!   syntax until the target world's invariants are checked there.
//! - **A refusal names its cause.** [`Refusal`] distinguishes unknown
//!   mechanism, unbound role, missing/incoherent units and unresolvable
//!   composed primitives — never a bare `None`.
//!
//! Pure: no IO, no store, no model handle. Domain labels are carried as
//! provenance (`known_domains`), never as a gate: a binding into a domain
//! the mechanism was not seeded with transfers on signature and units
//! alone, which is the cold-transfer property the evaluation measures.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::cogprim::{CogPrimitive, PortKind};

/// One role in a mechanism signature, carrying the port kind a bound entity
/// must be exchangeable through (the same vocabulary as primitive ports).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleSpec {
    pub name: String,
    pub kind: PortKind,
}

/// One directed relation between roles, predicate spelled as the source
/// world spells it (`flows`, `measures`, …). Signature matching is exact on
/// (predicate, from, to): analogy is earned by structure, not fuzz.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RelationSpec {
    pub predicate: String,
    pub from: String,
    pub to: String,
}

/// The domain-free shape of a mechanism.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub roles: Vec<RoleSpec>,
    pub relations: Vec<RelationSpec>,
    /// Quantity groups that must share one unit in any binding (e.g.
    /// inflow == stock level == outflow for a conserved flow). A group with
    /// incoherent units is not the same mechanism wearing different names;
    /// it is a different claim, and transfer refuses it by name.
    pub unit_groups: Vec<Vec<String>>,
}

/// A named mechanism: signature + invariants + the cognitive primitives
/// whose composition enacts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mechanism {
    pub id: String,
    pub name: String,
    pub description: String,
    pub signature: Signature,
    /// Structural guarantees a binding must re-verify in the target world.
    /// Carried into the verdict as conditions, never discharged here.
    pub invariants: Vec<String>,
    /// `CogPrimitive` ids this mechanism composes. [`bind_primitives`]
    /// resolves them against a primitive catalogue.
    pub primitive_ids: Vec<String>,
    /// Domains the mechanism was seeded from. Provenance only — transfer
    /// does not consult this list.
    pub known_domains: Vec<String>,
    pub provenance: String,
}

/// A request to instantiate a mechanism in a target world: every signature
/// role bound to an entity id, every unit-group quantity declared in a unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferRequest {
    pub mechanism_id: String,
    pub binding: BTreeMap<String, String>,
    pub units: BTreeMap<String, String>,
}

/// Why a transfer or bind was refused. Each variant names its offender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    UnknownMechanism {
        id: String,
    },
    UnboundRole {
        role: String,
    },
    UnitMissing {
        quantity: String,
    },
    UnitMismatch {
        group: Vec<String>,
        expected: String,
        offender: String,
        offender_unit: String,
    },
    UnknownPrimitive {
        id: String,
    },
    BindingTooLarge {
        roles: usize,
        bound: usize,
    },
    BridgeMismatch {
        bridge: String,
        animal: String,
        requested: String,
    },
    InsufficientSupport {
        mechanism: String,
        specimens: usize,
        sources: usize,
        required_sources: usize,
    },
    HeldOutTooWeak {
        mechanism: String,
        predicted: usize,
        required: usize,
    },
    RoleClash {
        name: String,
    },
    OutsideNiche {
        animal: String,
        environment: String,
    },
    MissingNicheRequirement {
        animal: String,
        missing: Vec<String>,
    },
    UnknownRoleMapping {
        role: String,
    },
    UnitConversionMissing {
        quantity: String,
        expected_from: String,
    },
    ExperimentMalformed {
        experiment: String,
        reason: String,
    },
    IntentionAuthority {
        intention: String,
        operation: String,
    },
    BranchConflict {
        branch: String,
        key: String,
    },
    CurriculumCycle {
        task: String,
        remaining: usize,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::UnknownMechanism { id } => write!(f, "unknown mechanism `{id}`"),
            Refusal::UnboundRole { role } => {
                write!(f, "role `{role}` is not bound")
            }
            Refusal::UnitMissing { quantity } => {
                write!(f, "quantity `{quantity}` declares no unit")
            }
            Refusal::UnitMismatch {
                group,
                expected,
                offender,
                offender_unit,
            } => write!(
                f,
                "unit group [{}] must share one unit: `{offender}` is `{offender_unit}`, expected `{expected}`",
                group.join(", ")
            ),
            Refusal::UnknownPrimitive { id } => {
                write!(f, "mechanism composes unknown primitive `{id}`")
            }
            Refusal::BindingTooLarge { roles, bound } => write!(
                f,
                "binding names {bound} roles but the signature has {roles}"
            ),
            Refusal::BridgeMismatch {
                bridge,
                animal,
                requested,
            } => write!(
                f,
                "bridge `{bridge}` carries animal `{animal}`, not `{requested}`"
            ),
            Refusal::InsufficientSupport {
                mechanism,
                specimens,
                sources,
                required_sources,
            } => write!(
                f,
                "`{mechanism}` has {specimens} attributed specimens from {sources} source(s), needs >= {required_sources} independent sources"
            ),
            Refusal::HeldOutTooWeak {
                mechanism,
                predicted,
                required,
            } => write!(
                f,
                "`{mechanism}` predicted {predicted} held-out specimen(s) correctly, needs >= {required}"
            ),
            Refusal::RoleClash { name } => write!(
                f,
                "role `{name}` appears with two different port kinds; composition refuses to guess which binding wins"
            ),
            Refusal::OutsideNiche {
                animal,
                environment,
            } => write!(
                f,
                "`{animal}` is outside its niche in environment `{environment}`"
            ),
            Refusal::MissingNicheRequirement { animal, missing } => write!(
                f,
                "`{animal}` niche requirements unmet: {}",
                missing.join(", ")
            ),
            Refusal::UnknownRoleMapping { role } => write!(
                f,
                "bridge maps role `{role}`, which the mechanism signature does not have"
            ),
            Refusal::UnitConversionMissing {
                quantity,
                expected_from,
            } => write!(
                f,
                "quantity `{quantity}` must declare unit `{expected_from}` (or the conversion target) for this bridge"
            ),
            Refusal::ExperimentMalformed { experiment, reason } => write!(
                f,
                "experiment `{experiment}` is malformed: {reason}"
            ),
            Refusal::IntentionAuthority {
                intention,
                operation,
            } => write!(
                f,
                "operation `{operation}` on intention `{intention}` needs its decision authority (or the intention is already abandoned)"
            ),
            Refusal::BranchConflict { branch, key } => write!(
                f,
                "merging branches `{branch}`: shared commitment `{key}` disagrees"
            ),
            Refusal::CurriculumCycle { task, remaining } => write!(
                f,
                "curriculum cannot order task `{task}`: {remaining} tasks remain with unmet prerequisites (cycle or missing prerequisite)"
            ),
        }
    }
}

impl std::error::Error for Refusal {}

/// Epistemic status of a transfer verdict. There is deliberately no
/// `Accepted` variant: acceptance is the target world's checks to give,
/// not this module's to presume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferStatus {
    /// Signature and units cohere; invariants still to verify in situ.
    Proposed,
}

impl TransferStatus {
    pub fn authorizes_action(self) -> bool {
        false
    }
}

/// The outcome of a successful transfer check: the binding to try, and the
/// conditions (the mechanism's invariants) the target must discharge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferVerdict {
    pub mechanism_id: String,
    pub binding: BTreeMap<String, String>,
    pub conditions: Vec<String>,
    pub status: TransferStatus,
}

impl TransferVerdict {
    pub fn authorizes_action(&self) -> bool {
        self.status.authorizes_action()
    }
}

fn find<'a>(registry: &'a [Mechanism], id: &str) -> Option<&'a Mechanism> {
    registry.iter().find(|m| m.id == id)
}

/// Check a transfer request against the registry. Refusals are ordered
/// deterministic: unknown mechanism, then over-large binding, then the
/// first unbound role in signature order, then the first missing unit,
/// then the first incoherent unit group in signature order.
pub fn transfer_check(
    registry: &[Mechanism],
    request: &TransferRequest,
) -> Result<TransferVerdict, Refusal> {
    let mechanism =
        find(registry, &request.mechanism_id).ok_or_else(|| Refusal::UnknownMechanism {
            id: request.mechanism_id.clone(),
        })?;
    if request.binding.len() > mechanism.signature.roles.len() {
        return Err(Refusal::BindingTooLarge {
            roles: mechanism.signature.roles.len(),
            bound: request.binding.len(),
        });
    }
    for role in &mechanism.signature.roles {
        if !request.binding.contains_key(&role.name) {
            return Err(Refusal::UnboundRole {
                role: role.name.clone(),
            });
        }
    }
    for group in &mechanism.signature.unit_groups {
        let mut expected: Option<(&str, &str)> = None;
        for quantity in group {
            let unit = request
                .units
                .get(quantity)
                .ok_or_else(|| Refusal::UnitMissing {
                    quantity: quantity.clone(),
                })?;
            match expected {
                None => expected = Some((quantity, unit)),
                Some((_, first)) if first != unit => {
                    return Err(Refusal::UnitMismatch {
                        group: group.clone(),
                        expected: first.to_string(),
                        offender: quantity.clone(),
                        offender_unit: unit.clone(),
                    });
                }
                Some(_) => {}
            }
        }
    }
    Ok(TransferVerdict {
        mechanism_id: mechanism.id.clone(),
        binding: request.binding.clone(),
        conditions: mechanism.invariants.clone(),
        status: TransferStatus::Proposed,
    })
}

/// Resolve every primitive a mechanism composes against a catalogue (the
/// engine's `builtin_primitives()` overlaid with edits, in runtime terms).
/// The seam that keeps mechanisms honest about being enactable at all.
pub fn bind_primitives(mechanism: &Mechanism, catalogue: &[CogPrimitive]) -> Result<(), Refusal> {
    let known: BTreeSet<&str> = catalogue.iter().map(|p| p.id.as_str()).collect();
    for id in &mechanism.primitive_ids {
        if !known.contains(id.as_str()) {
            return Err(Refusal::UnknownPrimitive { id: id.clone() });
        }
    }
    Ok(())
}

/// Navigate the catalogue by signature: mechanisms whose signature contains
/// every queried role and relation. Deterministic (ids sorted); an empty
/// query matches everything, which is the caller's choice to avoid.
pub fn classify(
    registry: &[Mechanism],
    query_roles: &[&str],
    query_relations: &[(String, String, String)],
) -> Vec<String> {
    let mut ids: Vec<String> = registry
        .iter()
        .filter(|m| {
            let roles: BTreeSet<&str> = m.signature.roles.iter().map(|r| r.name.as_str()).collect();
            let relations: BTreeSet<(&str, &str, &str)> = m
                .signature
                .relations
                .iter()
                .map(|r| (r.predicate.as_str(), r.from.as_str(), r.to.as_str()))
                .collect();
            query_roles.iter().all(|role| roles.contains(role))
                && query_relations.iter().all(|(p, from, to)| {
                    relations.contains(&(p.as_str(), from.as_str(), to.as_str()))
                })
        })
        .map(|m| m.id.clone())
        .collect();
    ids.sort();
    ids
}

fn role(name: &str) -> RoleSpec {
    RoleSpec {
        name: name.into(),
        kind: PortKind::Entity,
    }
}

fn rel(predicate: &str, from: &str, to: &str) -> RelationSpec {
    RelationSpec {
        predicate: predicate.into(),
        from: from.into(),
        to: to.into(),
    }
}

/// Seed catalogue: three mechanism families across disjoint domains. The
/// primitive ids are real `builtin_primitives()` ids — `bind_primitives`
/// against the builtin catalogue is tested, so the seeds cannot rot into
/// references to primitives that do not exist.
pub fn builtin_mechanisms() -> Vec<Mechanism> {
    vec![
        Mechanism {
            id: "conserved_flow".into(),
            name: "CONSERVED_FLOW".into(),
            description:
                "A quantity is held in a stock, moves through a channel and drains to a sink; inflow, stock level and outflow share one unit and the quantity is neither created nor destroyed inside the channel".into(),
            signature: Signature {
                roles: vec![role("stock"), role("channel"), role("sink")],
                relations: vec![
                    rel("flows_through", "stock", "channel"),
                    rel("drains_to", "channel", "sink"),
                ],
                unit_groups: vec![vec![
                    "inflow".into(),
                    "stock_level".into(),
                    "outflow".into(),
                ]],
            },
            invariants: vec![
                "conservation: inflow - outflow changes stock_level and nothing else".into(),
                "non-negativity: stock_level never drops below zero".into(),
            ],
            primitive_ids: vec!["observe".into(), "depends".into(), "calc".into()],
            known_domains: vec![
                "cs.queueing".into(),
                "chem.mass_balance".into(),
                "phys.circuit_charge".into(),
            ],
            provenance: "builtin".into(),
        },
        Mechanism {
            id: "negative_feedback".into(),
            name: "NEGATIVE_FEEDBACK".into(),
            description:
                "A sensor measures a plant, a comparator compares the measurement against a setpoint and an actuator drives the plant so the measured quantity moves toward the setpoint".into(),
            signature: Signature {
                roles: vec![
                    role("sensor"),
                    role("setpoint"),
                    role("actuator"),
                    role("plant"),
                ],
                relations: vec![
                    rel("measures", "sensor", "plant"),
                    rel("compares", "setpoint", "actuator"),
                    rel("regulates", "actuator", "plant"),
                ],
                unit_groups: vec![vec!["measured".into(), "commanded".into()]],
            },
            invariants: vec![
                "sign: increasing the measurement decreases the actuation".into(),
                "same-unit: measured and commanded quantities share a unit".into(),
            ],
            primitive_ids: vec!["state".into(), "check".into(), "predict".into()],
            known_domains: vec![
                "phys.governor".into(),
                "bio.homeostasis".into(),
                "cs.autoscaler".into(),
            ],
            provenance: "builtin".into(),
        },
        Mechanism {
            id: "diffusive_redistribution".into(),
            name: "DIFFUSIVE_REDISTRIBUTION".into(),
            description:
                "A concentration emits from a source into a medium and is absorbed at sinks; without work input the concentration does not increase away from the source".into(),
            signature: Signature {
                roles: vec![role("source"), role("medium"), role("sink")],
                relations: vec![
                    rel("emits_into", "source", "medium"),
                    rel("absorbed_by", "medium", "sink"),
                ],
                unit_groups: vec![vec![
                    "emitted".into(),
                    "ambient".into(),
                    "absorbed".into(),
                ]],
            },
            invariants: vec![
                "monotone: concentration never increases away from the source without work input"
                    .into(),
            ],
            primitive_ids: vec!["observe".into(), "predict".into()],
            known_domains: vec!["phys.thermal_conduction".into(), "bio.dispersal".into()],
            provenance: "builtin".into(),
        },
        Mechanism {
            id: "diagnose_discriminate".into(),
            name: "DIAGNOSE_DISCRIMINATE".into(),
            description:
                "Competing explanations of an observation are kept alive; the next test chosen is the one whose outcome best distinguishes them, and when no available test distinguishes, the honest answer is unknown"
                    .into(),
            signature: Signature {
                roles: vec![
                    role("observation"),
                    role("hypothesis"),
                    role("discriminating_test"),
                    role("conclusion"),
                ],
                relations: vec![
                    rel("explains", "hypothesis", "observation"),
                    rel("distinguished_by", "hypothesis", "discriminating_test"),
                    rel("verdict_on", "conclusion", "hypothesis"),
                ],
                unit_groups: vec![],
            },
            invariants: vec![
                "abstain: if no available test distinguishes the surviving hypotheses, the conclusion is unknown, not a guess".into(),
                "discriminate: the chosen test must predict different outcomes under at least two surviving hypotheses".into(),
            ],
            primitive_ids: vec![
                "observe".into(),
                "predict".into(),
                "check".into(),
                "abstain".into(),
            ],
            known_domains: vec![
                "sw.debugging".into(),
                "sci.experiment".into(),
                "ind.maintenance".into(),
            ],
            provenance: "builtin".into(),
        },
        Mechanism {
            id: "fork_join".into(),
            name: "FORK_JOIN".into(),
            description:
                "Work is fanned out to independent branches whose results are collected and reconciled by a single join; the join consumes every branch result or abstains"
                    .into(),
            signature: Signature {
                roles: vec![
                    role("work_item"),
                    role("branch"),
                    role("branch_result"),
                    role("reconciler"),
                ],
                relations: vec![
                    rel("fanned_out_to", "work_item", "branch"),
                    rel("produces", "branch", "branch_result"),
                    rel("reconciled_by", "branch_result", "reconciler"),
                ],
                unit_groups: vec![],
            },
            invariants: vec![
                "join: the reconciler sees every branch result; a missing result is abstention, not success".into(),
            ],
            primitive_ids: vec![
                "find".into(),
                "run".into(),
                "calc".into(),
                "check".into(),
            ],
            known_domains: vec![
                "cs.parallel".into(),
                "org.delegation".into(),
                "ind.production".into(),
            ],
            provenance: "builtin".into(),
        },
    ]
}

// ——————————————————————————————————————
// Atlas envelope: animals, environments, habitats, bridges, specimens
// ——————————————————————————————————————

/// What kind of reusable structure an [`Animal`] claims to be. The kind is
/// part of the envelope, not the signature: the same signature can be a
/// law in one environment and only a pattern in another, and the Atlas
/// must not upgrade claims silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnimalKind {
    Pattern,
    Mechanism,
    Operator,
    Law,
    Constraint,
}

impl AnimalKind {
    pub fn label(self) -> &'static str {
        match self {
            AnimalKind::Pattern => "pattern",
            AnimalKind::Mechanism => "mechanism",
            AnimalKind::Operator => "operator",
            AnimalKind::Law => "law",
            AnimalKind::Constraint => "constraint",
        }
    }
}

/// One recorded instantiation of an animal in an environment: the binding
/// and units that were actually used, kept with the animal so a later
/// reader can see where the signature has been claimed to hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Realization {
    pub environment: String,
    pub binding: BTreeMap<String, String>,
    pub units: BTreeMap<String, String>,
    /// Valid-time start (inclusive), ISO-8601. `None` = unbounded past.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<String>,
    /// Valid-time end (exclusive), ISO-8601. `None` = unbounded future.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until: Option<String>,
    /// Transaction time: when this realization became known, ISO-8601.
    /// `None` = known since unbounded past.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_at: Option<String>,
}

/// An "animal": a mechanism with its claim kind and its recorded
/// realizations — the Atlas-level object humans browse. The mechanism
/// itself stays the executable/composable core; the envelope adds what
/// kind of claim is being made and where it has been instantiated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Animal {
    pub id: String,
    pub name: String,
    pub kind: AnimalKind,
    pub mechanism: Mechanism,
    pub realizations: Vec<Realization>,
    /// Applicability envelope: where this animal may work and what must
    /// hold there. Empty niche = unspecified (no restriction claimed,
    /// and therefore no restriction enforced — check_niche says so).
    #[serde(default)]
    pub niche: Niche,
    #[serde(default)]
    pub preconditions: Vec<String>,
    #[serde(default)]
    pub failure_modes: Vec<String>,
    #[serde(default)]
    pub resource_profile: BTreeMap<String, String>,
}

/// Where an animal may operate: allowed environments (empty = any),
/// excluded environments (checked first — exclusion wins), and fact
/// requirements that must be established before instantiation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Niche {
    #[serde(default)]
    pub environments: Vec<String>,
    #[serde(default)]
    pub exclusions: Vec<String>,
    #[serde(default)]
    pub requirements: Vec<String>,
    /// Conditions the animal handles when present — supported, not
    /// required. Absence never refuses; presence is routing signal.
    #[serde(default)]
    pub supported: Vec<String>,
}

fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

impl Animal {
    pub fn from_mechanism(mechanism: Mechanism, kind: AnimalKind) -> Self {
        Animal {
            id: mechanism.id.clone(),
            name: mechanism.name.clone(),
            kind,
            mechanism,
            realizations: Vec::new(),
            niche: Niche::default(),
            preconditions: Vec::new(),
            failure_modes: Vec::new(),
            resource_profile: BTreeMap::new(),
        }
    }

    pub fn record_realization(&mut self, realization: Realization) {
        self.realizations.push(realization);
    }

    /// Deterministic structural fingerprint over id, roles and relations —
    /// the abstract "silhouette" two animals are compared by before anyone
    /// reads prose. Equal fingerprints mean equal signatures (up to the
    /// hash); different fingerprints prove nothing about similarity.
    pub fn fingerprint(&self) -> String {
        let mut canonical = format!("{}|{:?}|", self.id, self.kind);
        for role in &self.mechanism.signature.roles {
            canonical.push_str(&role.name);
            canonical.push(',');
        }
        canonical.push('|');
        for relation in &self.mechanism.signature.relations {
            canonical.push_str(&format!(
                "{}:{}>{};",
                relation.predicate, relation.from, relation.to
            ));
        }
        format!("{:016x}", fnv1a(&canonical))
    }

    /// Behavioral digest: the same animal structurally, but a different
    /// claim if its composed primitives, unit groups or invariants
    /// change. Signature identity and behavior identity are separate —
    /// a fingerprint match never upgrades a behavior change.
    pub fn behavior_digest(&self) -> String {
        let mut canonical = format!("{}|", self.id);
        for primitive in &self.mechanism.primitive_ids {
            canonical.push_str(primitive);
            canonical.push(',');
        }
        canonical.push('|');
        for group in &self.mechanism.signature.unit_groups {
            canonical.push_str(&group.join("+"));
            canonical.push(';');
        }
        canonical.push('|');
        for invariant in &self.mechanism.invariants {
            canonical.push_str(invariant);
            canonical.push(';');
        }
        format!("{:016x}", fnv1a(&canonical))
    }

    /// The mechanism as an explicit graph (see [`MechanismGraph`]).
    pub fn graph(&self) -> MechanismGraph {
        MechanismGraph::from_mechanism(&self.mechanism)
    }

    /// Routing manifest: what this animal supports (its transformation
    /// families), what it requires, what it excludes, and where it is
    /// preferred — the compact card a router reads before expanding
    /// the full animal.
    pub fn routing_manifest(&self) -> RoutingManifest {
        RoutingManifest {
            animal_id: self.id.clone(),
            supports: classify_families(&self.mechanism)
                .iter()
                .map(|f| f.label().to_string())
                .collect(),
            requires: self.niche.requirements.clone(),
            does_not_support: self
                .niche
                .exclusions
                .iter()
                .map(|e| format!("environment:{e}"))
                .collect(),
            different_from: Vec::new(),
            preferred_when: self.niche.environments.clone(),
        }
    }
}

/// An environment: the rules under which structures mean something —
/// unit system, semantics, valid operations. A descriptor here, not a
/// second ontology: the ontology crate remains the authority on kinds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub unit_system: String,
    pub semantics: String,
}

/// A habitat: one concrete instance of an environment — a particular
/// machine, reactor, repository — with its role binding filled in.
/// Instantiation runs the same [`transfer_check`] as any other request;
/// a habitat carries no authority of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Habitat {
    pub id: String,
    pub environment_id: String,
    pub name: String,
    pub binding: BTreeMap<String, String>,
}

impl Habitat {
    pub fn instantiate(
        &self,
        registry: &[Mechanism],
        mechanism_id: &str,
        units: &BTreeMap<String, String>,
    ) -> Result<TransferVerdict, Refusal> {
        transfer_check(
            registry,
            &TransferRequest {
                mechanism_id: mechanism_id.to_string(),
                binding: self.binding.clone(),
                units: units.clone(),
            },
        )
    }
}

/// A bridge: the recorded mapping of one animal between two environments —
/// what is preserved, what is lost, what must be assumed. A bridge is
/// data about an analogy, validated by running the same transfer check
/// in the target; it never upgrades the verdict beyond `Proposed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bridge {
    pub id: String,
    pub animal_id: String,
    pub from_environment: String,
    pub to_environment: String,
    pub preserved: Vec<String>,
    pub lost: Vec<String>,
    pub assumptions: Vec<String>,
    /// Source-role -> target-role mapping. Keys must be roles of the
    /// carried mechanism; values are target-world names this crate
    /// cannot verify and therefore does not judge.
    #[serde(default)]
    pub role_mapping: BTreeMap<String, String>,
    /// Declared unit conversions the transfer relies on. A conversion
    /// is recorded semantics with its assumption stated — validating a
    /// bridge never performs the numeric conversion itself.
    #[serde(default)]
    pub unit_conversions: Vec<UnitConversion>,
}

/// One declared conversion: `quantity` declared in `from` units may be
/// read in `to` units under `assumption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitConversion {
    pub quantity: String,
    pub from: String,
    pub to: String,
    pub assumption: String,
}

impl Bridge {
    pub fn validate(
        &self,
        registry: &[Mechanism],
        request: &TransferRequest,
    ) -> Result<TransferVerdict, Refusal> {
        if request.mechanism_id != self.animal_id {
            return Err(Refusal::BridgeMismatch {
                bridge: self.id.clone(),
                animal: self.animal_id.clone(),
                requested: request.mechanism_id.clone(),
            });
        }
        if let Some(mechanism) = registry.iter().find(|m| m.id == self.animal_id) {
            for role in self.role_mapping.keys() {
                if !mechanism.signature.roles.iter().any(|r| &r.name == role) {
                    return Err(Refusal::UnknownRoleMapping { role: role.clone() });
                }
            }
        }
        for conversion in &self.unit_conversions {
            let declared = request.units.get(&conversion.quantity).map(|u| u.as_str());
            if declared != Some(conversion.from.as_str())
                && declared != Some(conversion.to.as_str())
            {
                return Err(Refusal::UnitConversionMissing {
                    quantity: conversion.quantity.clone(),
                    expected_from: conversion.from.clone(),
                });
            }
        }
        transfer_check(registry, request)
    }
}

/// One observed occurrence attributed (or not) to a mechanism. Specimens
/// are evidence, not animals: a census over specimens is how support for a
/// candidate becomes inspectable instead of asserted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Specimen {
    pub id: String,
    pub source: String,
    pub mechanism_id: Option<String>,
    pub note: String,
    /// Held out of the support that proposed a candidate (evaluation
    /// specimen, not training support).
    #[serde(default)]
    pub held_out: bool,
    /// The mechanism predicted this specimen correctly.
    #[serde(default)]
    pub predicted_ok: bool,
}

/// Support census: (mechanism id, specimen count), sorted by id.
/// Unattributed specimens are not counted anywhere.
pub fn census(specimens: &[Specimen]) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for specimen in specimens {
        if let Some(id) = &specimen.mechanism_id {
            *counts.entry(id.clone()).or_insert(0) += 1;
        }
    }
    counts.into_iter().collect()
}

// ——————————————————————————————————————
// Learning loop: candidates, maturity, revalidation, dividend, validity
// ——————————————————————————————————————

impl Realization {
    /// True when `t` (ISO-8601, same format as the bounds — lexicographic
    /// order is chronological for same-format UTC timestamps) falls in
    /// [valid_from, valid_until). Unbounded ends are open.
    pub fn valid_at(&self, t: &str) -> bool {
        if let Some(from) = &self.valid_from {
            if t < from.as_str() {
                return false;
            }
        }
        if let Some(until) = &self.valid_until {
            if t >= until.as_str() {
                return false;
            }
        }
        true
    }

    /// True when this realization was already known at `t` (transaction
    /// time). Unrecorded knowledge time counts as known.
    pub fn known_by(&self, t: &str) -> bool {
        match &self.known_at {
            None => true,
            Some(known) => known.as_str() <= t,
        }
    }
}

/// Support policy for promoting specimens into a candidate mechanism:
/// how many independent sources must attest, and how many held-out
/// specimens the pattern must predict correctly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupportPolicy {
    pub min_specimens: usize,
    pub min_sources: usize,
    pub min_heldout_predicted: usize,
}

fn attributed<'a>(specimens: &'a [Specimen], mechanism_id: &str) -> Vec<&'a Specimen> {
    specimens
        .iter()
        .filter(|s| s.mechanism_id.as_deref() == Some(mechanism_id))
        .collect()
}

/// Wake–sleep abstraction step, bounded: a template mechanism becomes a
/// candidate only when independent sources attest it and held-out
/// specimens confirm it predicts. The candidate's provenance records the
/// counts; promotion past candidate stays a separate, verified act.
pub fn candidate_from_census(
    template: &Mechanism,
    specimens: &[Specimen],
    policy: &SupportPolicy,
) -> Result<Mechanism, Refusal> {
    let hits = attributed(specimens, &template.id);
    let sources: BTreeSet<&str> = hits.iter().map(|s| s.source.as_str()).collect();
    if hits.len() < policy.min_specimens || sources.len() < policy.min_sources {
        return Err(Refusal::InsufficientSupport {
            mechanism: template.id.clone(),
            specimens: hits.len(),
            sources: sources.len(),
            required_sources: policy.min_sources,
        });
    }
    let held_predicted = hits.iter().filter(|s| s.held_out && s.predicted_ok).count();
    if held_predicted < policy.min_heldout_predicted {
        return Err(Refusal::HeldOutTooWeak {
            mechanism: template.id.clone(),
            predicted: held_predicted,
            required: policy.min_heldout_predicted,
        });
    }
    let mut candidate = template.clone();
    candidate.provenance = format!(
        "candidate(support={},sources={},heldout={})",
        hits.len(),
        sources.len(),
        held_predicted
    );
    Ok(candidate)
}

/// Maturity ladder for a mechanism, computed from its specimens —
/// the same Observed/Supported/Accepted distinction `structural` uses,
/// derived here from census evidence instead of delta generalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Maturity {
    Observed,
    Supported,
    Accepted,
}

pub fn maturity_of(mechanism_id: &str, specimens: &[Specimen]) -> Maturity {
    let hits = attributed(specimens, mechanism_id);
    if hits.is_empty() {
        return Maturity::Observed;
    }
    let sources: BTreeSet<&str> = hits.iter().map(|s| s.source.as_str()).collect();
    let (held_total, held_ok) = hits.iter().fold((0usize, 0usize), |(t, ok), s| {
        if s.held_out {
            (t + 1, ok + usize::from(s.predicted_ok))
        } else {
            (t, ok)
        }
    });
    if sources.len() >= 2 && held_total > 0 && held_ok * 2 >= held_total {
        Maturity::Accepted
    } else {
        Maturity::Supported
    }
}

/// Only `Accepted` mechanisms may be frozen against edits. Maturity is
/// computed, never stored — freezing follows evidence, not a flag.
pub fn may_freeze(maturity: Maturity) -> bool {
    maturity == Maturity::Accepted
}

/// One registry entry's revalidation outcome against a catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revalidation {
    pub mechanism_id: String,
    pub ok: bool,
    pub missing: Option<String>,
}

/// Re-check every mechanism's composed primitives against a catalogue —
/// the stale-skill sweep: a library entry whose primitives vanished or
/// were renamed reports `ok: false` with the missing id named, instead
/// of failing later at first use. Sorted by mechanism id.
pub fn revalidate_all(registry: &[Mechanism], catalogue: &[CogPrimitive]) -> Vec<Revalidation> {
    let mut sorted: Vec<&Mechanism> = registry.iter().collect();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    sorted
        .into_iter()
        .map(|mechanism| match bind_primitives(mechanism, catalogue) {
            Ok(()) => Revalidation {
                mechanism_id: mechanism.id.clone(),
                ok: true,
                missing: None,
            },
            Err(Refusal::UnknownPrimitive { id }) => Revalidation {
                mechanism_id: mechanism.id.clone(),
                ok: false,
                missing: Some(id),
            },
            Err(_) => Revalidation {
                mechanism_id: mechanism.id.clone(),
                ok: false,
                missing: None,
            },
        })
        .collect()
}

/// One measured reuse: what a task cost cold vs with the mechanism's
/// context/primitive reused, and whether the outcome validated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReuseEvent {
    pub mechanism_id: String,
    pub cold_tokens: u64,
    pub reused_tokens: u64,
    pub validated: bool,
}

/// Aggregated reuse dividend for one mechanism.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dividend {
    pub mechanism_id: String,
    pub uses: u64,
    pub cold_tokens: u64,
    pub reused_tokens: u64,
    pub validated: u64,
}

impl Dividend {
    /// Tokens saved per thousand cold tokens. Zero when nothing was
    /// spent cold (no denominator, no claimed saving).
    pub fn saved_permille(&self) -> u64 {
        self.cold_tokens
            .checked_sub(self.reused_tokens)
            .and_then(|saved| saved.checked_mul(1000))
            .and_then(|numerator| numerator.checked_div(self.cold_tokens))
            .unwrap_or(0)
    }
}

/// Dividend report over reuse events, sorted by mechanism id.
pub fn dividend_report(events: &[ReuseEvent]) -> Vec<Dividend> {
    let mut by_id: BTreeMap<String, Dividend> = BTreeMap::new();
    for event in events {
        let entry = by_id
            .entry(event.mechanism_id.clone())
            .or_insert_with(|| Dividend {
                mechanism_id: event.mechanism_id.clone(),
                uses: 0,
                cold_tokens: 0,
                reused_tokens: 0,
                validated: 0,
            });
        entry.uses += 1;
        entry.cold_tokens += event.cold_tokens;
        entry.reused_tokens += event.reused_tokens;
        entry.validated += u64::from(event.validated);
    }
    by_id.into_values().collect()
}

/// One task attempt against a library of a given size (mechanism count).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskOutcome {
    pub task_id: String,
    pub library_size: usize,
    pub validated: bool,
}

/// Success-vs-library-size curve: (library_size, validated, total) per
/// distinct library size, sorted. The shape that tells whether the
/// library is compounding or merely growing.
pub fn library_curve(outcomes: &[TaskOutcome]) -> Vec<(usize, u64, u64)> {
    let mut by_size: BTreeMap<usize, (u64, u64)> = BTreeMap::new();
    for outcome in outcomes {
        let entry = by_size.entry(outcome.library_size).or_insert((0, 0));
        entry.1 += 1;
        entry.0 += u64::from(outcome.validated);
    }
    by_size
        .into_iter()
        .map(|(size, (validated, total))| (size, validated, total))
        .collect()
}

/// Backward-transfer gains: task ids that failed against the early
/// library and validated on rerun against the later one, sorted.
/// A task present in both runs with validated=false → true.
pub fn backward_gains(early: &[TaskOutcome], rerun: &[TaskOutcome]) -> Vec<String> {
    let early_failed: BTreeSet<&str> = early
        .iter()
        .filter(|o| !o.validated)
        .map(|o| o.task_id.as_str())
        .collect();
    let mut gains: Vec<String> = rerun
        .iter()
        .filter(|o| o.validated && early_failed.contains(o.task_id.as_str()))
        .map(|o| o.task_id.clone())
        .collect();
    gains.sort();
    gains.dedup();
    gains
}

// ——————————————————————————————————————
// Chat-23 calculus: niche, instances, families, topology, combinators,
// sorter, Braille anatomy (pure render data; TUI/GUI consume it)
// ——————————————————————————————————————

impl Animal {
    /// Niche admissibility. Exclusions win over inclusions; an empty
    /// environment list means "any environment" (unspecified niche —
    /// nothing claimed, nothing enforced). Requirements must already
    /// be established facts.
    pub fn check_niche(&self, environment: &str, facts: &BTreeSet<String>) -> Result<(), Refusal> {
        let outside = self.niche.exclusions.iter().any(|e| e == environment)
            || (!self.niche.environments.is_empty()
                && !self.niche.environments.iter().any(|e| e == environment));
        if outside {
            return Err(Refusal::OutsideNiche {
                animal: self.id.clone(),
                environment: environment.to_string(),
            });
        }
        let missing: Vec<String> = self
            .niche
            .requirements
            .iter()
            .filter(|r| !facts.contains(*r))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(Refusal::MissingNicheRequirement {
                animal: self.id.clone(),
                missing,
            });
        }
        Ok(())
    }

    /// Compact tokensaver reference: species id + structural fingerprint.
    /// A model can be handed this instead of a page of prose and expand
    /// the animal only when it needs to inspect it.
    pub fn reference(&self) -> String {
        format!("animal://{}/{}", self.id, self.fingerprint())
    }
}

/// One individual: a species instantiated on particular world objects in
/// one ecology. The instance carries the binding it runs under and the
/// receipts it has produced; the species definition stays untouched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnimalInstance {
    pub species_id: String,
    pub ecology_id: String,
    pub binding: BTreeMap<String, String>,
    pub state: String,
    pub receipt_refs: Vec<String>,
}

pub fn instantiate_animal(animal: &Animal, habitat: &Habitat) -> AnimalInstance {
    AnimalInstance {
        species_id: animal.id.clone(),
        ecology_id: habitat.id.clone(),
        binding: habitat.binding.clone(),
        state: "proposed".into(),
        receipt_refs: Vec::new(),
    }
}

/// Fundamental transformation families (chat-23 taxonomy): what a
/// mechanism does, independent of the discipline that named it.
/// Derivation from composed primitive ids is a documented heuristic
/// table over catalogue verbs; unknown ids contribute no family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Family {
    Observe,
    Represent,
    Transform,
    Decompose,
    Compose,
    Compare,
    Select,
    Infer,
    Constrain,
    Route,
    Control,
    Discover,
    Store,
    Recover,
    Learn,
    Verify,
}

impl Family {
    pub fn label(self) -> &'static str {
        match self {
            Family::Observe => "observe",
            Family::Represent => "represent",
            Family::Transform => "transform",
            Family::Decompose => "decompose",
            Family::Compose => "compose",
            Family::Compare => "compare",
            Family::Select => "select",
            Family::Infer => "infer",
            Family::Constrain => "constrain",
            Family::Route => "route",
            Family::Control => "control",
            Family::Discover => "discover",
            Family::Store => "store",
            Family::Recover => "recover",
            Family::Learn => "learn",
            Family::Verify => "verify",
        }
    }
}

pub fn classify_families(mechanism: &Mechanism) -> Vec<Family> {
    let has = |ids: &[&str]| {
        mechanism
            .primitive_ids
            .iter()
            .any(|p| ids.contains(&p.as_str()))
    };
    let mut out = Vec::new();
    if has(&["observe", "find", "state"]) {
        out.push(Family::Observe);
    }
    if has(&["custom_query"]) {
        out.push(Family::Represent);
    }
    if has(&["convert", "calc"]) {
        out.push(Family::Transform);
    }
    if has(&["relate"]) {
        out.push(Family::Compose);
    }
    if has(&["diff"]) {
        out.push(Family::Compare);
    }
    if has(&["choose", "score"]) {
        out.push(Family::Select);
    }
    if has(&["predict"]) {
        out.push(Family::Infer);
    }
    if has(&["escalate"]) {
        out.push(Family::Route);
    }
    if has(&["run"]) {
        out.push(Family::Control);
    }
    if has(&["depends", "callees", "callers"]) {
        out.push(Family::Discover);
    }
    if has(&["remember"]) {
        out.push(Family::Store);
    }
    if has(&["check", "tests"]) {
        out.push(Family::Verify);
    }
    out
}

/// Structural topology of a signature graph (undirected cycle rank over
/// role relations): rank >= 2 Mesh, rank 1 Cyclic, else Branching when
/// any role has in/out degree > 1, else Linear. This describes the
/// signature as written — a feedback loop closed through world dynamics
/// but not through a signature relation still reads Branching, honestly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Topology {
    Linear,
    Branching,
    Cyclic,
    Mesh,
}

impl Topology {
    pub fn label(self) -> &'static str {
        match self {
            Topology::Linear => "linear",
            Topology::Branching => "branching",
            Topology::Cyclic => "cyclic",
            Topology::Mesh => "mesh",
        }
    }
}

pub fn topology_of(signature: &Signature) -> Topology {
    let mut adjacency: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for role in &signature.roles {
        adjacency.entry(role.name.as_str()).or_default();
    }
    let mut edges: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut indeg: BTreeMap<&str, usize> = BTreeMap::new();
    let mut outdeg: BTreeMap<&str, usize> = BTreeMap::new();
    for relation in &signature.relations {
        if !adjacency.contains_key(relation.from.as_str())
            || !adjacency.contains_key(relation.to.as_str())
        {
            continue;
        }
        let (a, b) = if relation.from <= relation.to {
            (relation.from.as_str(), relation.to.as_str())
        } else {
            (relation.to.as_str(), relation.from.as_str())
        };
        if edges.insert((a, b)) {
            adjacency.get_mut(a).expect("role").insert(b);
            adjacency.get_mut(b).expect("role").insert(a);
        }
        *outdeg.entry(relation.from.as_str()).or_insert(0) += 1;
        *indeg.entry(relation.to.as_str()).or_insert(0) += 1;
    }
    let vertices = adjacency.len() as i64;
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let mut components: i64 = 0;
    for start in adjacency.keys() {
        if visited.contains(start) {
            continue;
        }
        components += 1;
        let mut stack = vec![*start];
        visited.insert(start);
        while let Some(node) = stack.pop() {
            for next in &adjacency[node] {
                if visited.insert(next) {
                    stack.push(next);
                }
            }
        }
    }
    let rank = edges.len() as i64 - vertices + components;
    if rank >= 2 {
        Topology::Mesh
    } else if rank == 1 {
        Topology::Cyclic
    } else if indeg.values().chain(outdeg.values()).any(|d| *d > 1) {
        Topology::Branching
    } else {
        Topology::Linear
    }
}

/// Mechanism-calculus combinators (chat-23 §5). Composition is
/// structural: the composed mechanism records the combinator and both
/// parents in its provenance; it does not yet claim an executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Combinator {
    Then,
    Parallel,
    Fork,
    Join,
    Map,
    Fold,
    Branch,
    Loop,
    Feedback,
    Route,
    Race,
    Checkpoint,
    Retry,
    Compensate,
    Observe,
    Verify,
}

impl Combinator {
    pub fn label(self) -> &'static str {
        match self {
            Combinator::Then => "then",
            Combinator::Parallel => "parallel",
            Combinator::Fork => "fork",
            Combinator::Join => "join",
            Combinator::Map => "map",
            Combinator::Fold => "fold",
            Combinator::Branch => "branch",
            Combinator::Loop => "loop",
            Combinator::Feedback => "feedback",
            Combinator::Route => "route",
            Combinator::Race => "race",
            Combinator::Checkpoint => "checkpoint",
            Combinator::Retry => "retry",
            Combinator::Compensate => "compensate",
            Combinator::Observe => "observe",
            Combinator::Verify => "verify",
        }
    }
}

/// Compose two mechanisms under a combinator. Roles union by name —
/// the same name with a different port kind is a `RoleClash`, never a
/// silent preference. Relations, unit groups, invariants and primitive
/// ids concatenate with exact duplicates removed.
pub fn compose(a: &Mechanism, combinator: Combinator, b: &Mechanism) -> Result<Mechanism, Refusal> {
    let mut roles: Vec<RoleSpec> = a.signature.roles.clone();
    for role in &b.signature.roles {
        match roles.iter().find(|r| r.name == role.name) {
            Some(existing) if existing.kind != role.kind => {
                return Err(Refusal::RoleClash {
                    name: role.name.clone(),
                })
            }
            Some(_) => {}
            None => roles.push(role.clone()),
        }
    }
    let mut relations = a.signature.relations.clone();
    for relation in &b.signature.relations {
        if !relations.contains(relation) {
            relations.push(relation.clone());
        }
    }
    let mut unit_groups = a.signature.unit_groups.clone();
    unit_groups.extend(b.signature.unit_groups.iter().cloned());
    let mut invariants = a.invariants.clone();
    for invariant in &b.invariants {
        if !invariants.contains(invariant) {
            invariants.push(invariant.clone());
        }
    }
    let mut primitive_ids = a.primitive_ids.clone();
    for primitive in &b.primitive_ids {
        if !primitive_ids.contains(primitive) {
            primitive_ids.push(primitive.clone());
        }
    }
    let known_domains: Vec<String> = a
        .known_domains
        .iter()
        .chain(b.known_domains.iter())
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok(Mechanism {
        id: format!("{}:{}+{}", combinator.label(), a.id, b.id),
        name: format!(
            "{}({},{})",
            combinator.label().to_uppercase(),
            a.name,
            b.name
        ),
        description: format!(
            "{} composition of {} and {}; structural composition recorded, execution follows the composed primitives",
            combinator.label().to_uppercase(),
            a.id,
            b.id
        ),
        signature: Signature {
            roles,
            relations,
            unit_groups,
        },
        invariants,
        primitive_ids,
        known_domains,
        provenance: format!("compose:{}:{}+{}", combinator.label(), a.id, b.id),
    })
}

/// One sorter outcome: a transfer request's verdict. The sorter applies
/// hard admissibility first (transfer_check refusals stay visible) and
/// only then orders admissible candidates ahead of refused ones, by id
/// within each class — criteria are preserved, never collapsed into
/// one score.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortEntry {
    pub mechanism_id: String,
    pub outcome: Result<TransferVerdict, Refusal>,
}

pub fn sort_requests(registry: &[Mechanism], requests: &[TransferRequest]) -> Vec<SortEntry> {
    let mut entries: Vec<SortEntry> = requests
        .iter()
        .map(|request| SortEntry {
            mechanism_id: request.mechanism_id.clone(),
            outcome: transfer_check(registry, request),
        })
        .collect();
    entries.sort_by(|x, y| {
        y.outcome
            .is_ok()
            .cmp(&x.outcome.is_ok())
            .then(x.mechanism_id.cmp(&y.mechanism_id))
    });
    entries
}

/// Braille raster canvas: 2x4 dots per cell, the geometric substrate a
/// TUI draws anatomy with. Pure data — terminals, GUIs and tests all
/// render from the same cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrailleCanvas {
    pub width: usize,
    pub height: usize,
    cells: Vec<u8>,
}

impl BrailleCanvas {
    pub fn new(width: usize, height: usize) -> Self {
        BrailleCanvas {
            width,
            height,
            cells: vec![0; width * height],
        }
    }

    pub fn set_pixel(&mut self, x: usize, y: usize) {
        if x >= self.width * 2 || y >= self.height * 4 {
            return;
        }
        let (cx, dx) = (x / 2, x % 2);
        let (cy, dy) = (y / 4, y % 4);
        let bit = match (dx, dy) {
            (0, 0) => 0x01,
            (0, 1) => 0x02,
            (0, 2) => 0x04,
            (1, 0) => 0x08,
            (1, 1) => 0x10,
            (1, 2) => 0x20,
            (0, 3) => 0x40,
            _ => 0x80,
        };
        self.cells[cy * self.width + cx] |= bit;
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        for cy in 0..self.height {
            if cy > 0 {
                out.push('\n');
            }
            for cx in 0..self.width {
                let cell = self.cells[cy * self.width + cx];
                out.push(char::from_u32(0x2800 + u32::from(cell)).unwrap_or('\u{2800}'));
            }
        }
        out
    }
}

fn draw_line(canvas: &mut BrailleCanvas, x0: i64, y0: i64, x1: i64, y1: i64) {
    let mut x = x0;
    let mut y = y0;
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        if x >= 0 && y >= 0 {
            canvas.set_pixel(x as usize, y as usize);
        }
        if x == x1 && y == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

/// Geometric anatomy: the animal as an enclosing hull (its niche
/// boundary) containing role nodes positioned by topology — cyclic
/// signatures on a circle, others along a chain — with relation edges
/// drawn between node centres. Same animal, same identity, whichever
/// geometry a surface chooses; this is the chain/circle base geometry.
pub fn render_anatomy(animal: &Animal, width_cells: usize, height_cells: usize) -> String {
    let mut canvas = BrailleCanvas::new(width_cells.max(4), height_cells.max(3));
    let pw = (canvas.width * 2) as i64;
    let ph = (canvas.height * 4) as i64;
    // Hull: applicability boundary, one pixel inside the canvas edge.
    for x in 1..pw - 1 {
        canvas.set_pixel(x as usize, 1);
        canvas.set_pixel(x as usize, (ph - 2) as usize);
    }
    for y in 1..ph - 1 {
        canvas.set_pixel(1, y as usize);
        canvas.set_pixel((pw - 2) as usize, y as usize);
    }
    let roles = &animal.mechanism.signature.roles;
    let n = roles.len().max(1) as i64;
    let cyclic = matches!(
        topology_of(&animal.mechanism.signature),
        Topology::Cyclic | Topology::Mesh
    );
    let mut centers: Vec<(i64, i64)> = Vec::with_capacity(roles.len());
    for (i, _) in roles.iter().enumerate() {
        let i = i as i64;
        let (x, y) = if cyclic {
            let angle =
                (i as f64) * std::f64::consts::TAU / (n as f64) - std::f64::consts::FRAC_PI_2;
            let radius = (pw.min(ph) / 4).max(2) as f64;
            (
                pw / 2 + (radius * angle.cos()).round() as i64,
                ph / 2 + (radius * angle.sin()).round() as i64,
            )
        } else if n == 1 {
            (pw / 2, ph / 2)
        } else {
            (2 + i * (pw - 5) / (n - 1), ph / 2)
        };
        centers.push((x.clamp(2, pw - 3), y.clamp(2, ph - 3)));
    }
    let index_of = |name: &str| roles.iter().position(|r| r.name == name);
    for relation in &animal.mechanism.signature.relations {
        if let (Some(from), Some(to)) = (index_of(&relation.from), index_of(&relation.to)) {
            let (x0, y0) = centers[from];
            let (x1, y1) = centers[to];
            draw_line(&mut canvas, x0, y0, x1, y1);
        }
    }
    for &(cx, cy) in &centers {
        for dy in -1..=1 {
            for dx in -1..=1 {
                canvas.set_pixel((cx + dx) as usize, (cy + dy) as usize);
            }
        }
    }
    canvas.render()
}

/// Text legend for a rendered anatomy: identity, reference, roles,
/// relations, invariants, niche, preconditions, failure modes and
/// resource profile — the label pane a TUI/GUI shows beside geometry.
/// Meaning never depends on glyph or colour alone.
pub fn anatomy_legend(animal: &Animal) -> String {
    let mut out = format!(
        "ANIMAL {} ({}) {}\nREF {}\n",
        animal.id,
        animal.kind.label(),
        animal.fingerprint(),
        animal.reference()
    );
    out.push_str("ROLES\n");
    for role in &animal.mechanism.signature.roles {
        out.push_str(&format!("  {} : {:?}\n", role.name, role.kind));
    }
    out.push_str("RELATIONS\n");
    for relation in &animal.mechanism.signature.relations {
        out.push_str(&format!(
            "  {} -{}-> {}\n",
            relation.from, relation.predicate, relation.to
        ));
    }
    if !animal.mechanism.invariants.is_empty() {
        out.push_str("INVARIANTS\n");
        for invariant in &animal.mechanism.invariants {
            out.push_str(&format!("  {invariant}\n"));
        }
    }
    if !animal.niche.environments.is_empty()
        || !animal.niche.exclusions.is_empty()
        || !animal.niche.requirements.is_empty()
    {
        out.push_str("NICHE\n");
        if !animal.niche.environments.is_empty() {
            out.push_str(&format!(
                "  environments: {}\n",
                animal.niche.environments.join(", ")
            ));
        }
        if !animal.niche.exclusions.is_empty() {
            out.push_str(&format!(
                "  exclusions: {}\n",
                animal.niche.exclusions.join(", ")
            ));
        }
        if !animal.niche.requirements.is_empty() {
            out.push_str(&format!(
                "  requirements: {}\n",
                animal.niche.requirements.join(", ")
            ));
        }
    }
    if !animal.failure_modes.is_empty() {
        out.push_str("FAILURE MODES\n");
        for mode in &animal.failure_modes {
            out.push_str(&format!("  {mode}\n"));
        }
    }
    if !animal.resource_profile.is_empty() {
        out.push_str("RESOURCE PROFILE\n");
        for (key, value) in &animal.resource_profile {
            out.push_str(&format!("  {key}: {value}\n"));
        }
    }
    out
}

// ——————————————————————————————————————
// Discovery Lab adapter (plain-data seam)
// ——————————————————————————————————————

/// Plain-data mirror of a certified pattern's audit essentials
/// (`physis-reasoning::patterns::CertifiedPattern` fields), so the
/// specimens census can consume pattern evidence without cognition
/// depending on reasoning. Callers extract; this crate interprets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatternEvidence {
    pub entity: String,
    pub predicate: String,
    pub body: String,
    pub backing_seqs: Vec<u64>,
}

/// Certified patterns become specimens attributed to a mechanism: one
/// specimen per pattern, source `patterns:<entity>|<predicate>`, note =
/// the compressed pattern body. Attribution is the caller's claim —
/// this fn records it, it does not infer it.
pub fn specimens_from_patterns(evidences: &[PatternEvidence], mechanism_id: &str) -> Vec<Specimen> {
    evidences
        .iter()
        .map(|ev| Specimen {
            id: format!(
                "pattern:{}|{}@{}",
                ev.entity,
                ev.predicate,
                ev.backing_seqs.first().copied().unwrap_or(0)
            ),
            source: format!("patterns:{}|{}", ev.entity, ev.predicate),
            mechanism_id: Some(mechanism_id.to_string()),
            note: ev.body.clone(),
            held_out: false,
            predicted_ok: false,
        })
        .collect()
}

/// Plain-data mirror of a structural transformation's census essentials
/// (`structural::StructuralTransformation`: pattern family, provenance,
/// status). Same seam discipline as [`PatternEvidence`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransformationEvidence {
    pub family: String,
    pub sources: Vec<String>,
    pub status: String,
}

/// Structural transformations become specimens likewise: source
/// `structural:<family>`, note carries status and provenance count.
pub fn specimens_from_transformations(
    evidences: &[TransformationEvidence],
    mechanism_id: &str,
) -> Vec<Specimen> {
    evidences
        .iter()
        .enumerate()
        .map(|(index, ev)| Specimen {
            id: format!("structural:{}#{}", ev.family, index),
            source: format!("structural:{}", ev.family),
            mechanism_id: Some(mechanism_id.to_string()),
            note: format!("status={} sources={}", ev.status, ev.sources.join(",")),
            held_out: false,
            predicted_ok: false,
        })
        .collect()
}

// ——————————————————————————————————————
// Chat-24 additions: explicit graph, evidence digest, routing
// manifest, resource ecology, experiments (pure data + checks)
// ——————————————————————————————————————

/// Edge semantics in a mechanism graph. Data edges are what signature
/// relations assert today; control and resource edges are first-class
/// kinds so a graph can grow them without a format change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeKind {
    Data,
    Control,
    Resource,
}

impl EdgeKind {
    pub fn label(self) -> &'static str {
        match self {
            EdgeKind::Data => "data",
            EdgeKind::Control => "control",
            EdgeKind::Resource => "resource",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MechanismEdge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    pub predicate: String,
}

/// A mechanism rendered as an explicit graph: role nodes plus typed
/// edges. Derived from the signature — the graph adds no claims the
/// signature does not already make.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MechanismGraph {
    pub nodes: Vec<String>,
    pub edges: Vec<MechanismEdge>,
}

impl MechanismGraph {
    pub fn from_mechanism(mechanism: &Mechanism) -> Self {
        MechanismGraph {
            nodes: mechanism
                .signature
                .roles
                .iter()
                .map(|r| r.name.clone())
                .collect(),
            edges: mechanism
                .signature
                .relations
                .iter()
                .map(|relation| MechanismEdge {
                    from: relation.from.clone(),
                    to: relation.to.clone(),
                    kind: EdgeKind::Data,
                    predicate: relation.predicate.clone(),
                })
                .collect(),
        }
    }

    pub fn edges_of_kind(&self, kind: EdgeKind) -> Vec<&MechanismEdge> {
        self.edges.iter().filter(|e| e.kind == kind).collect()
    }
}

/// The compact routing card for an animal (chat-24 §17): a router reads
/// this before expanding the full animal definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingManifest {
    pub animal_id: String,
    pub supports: Vec<String>,
    pub requires: Vec<String>,
    pub does_not_support: Vec<String>,
    pub different_from: Vec<String>,
    pub preferred_when: Vec<String>,
}

/// Evidence digest over the specimens attributed to a mechanism:
/// order-independent (sorted by specimen id), changes when support
/// changes. The third identifier beside signature and behavior.
pub fn evidence_digest(specimens: &[Specimen], mechanism_id: &str) -> String {
    let mut hits: Vec<&Specimen> = specimens
        .iter()
        .filter(|s| s.mechanism_id.as_deref() == Some(mechanism_id))
        .collect();
    hits.sort_by(|a, b| a.id.cmp(&b.id).then(a.note.cmp(&b.note)));
    let mut canonical = format!("{}|", mechanism_id);
    for specimen in hits {
        canonical.push_str(&specimen.id);
        canonical.push(':');
        canonical.push_str(&specimen.note);
        canonical.push(';');
    }
    format!("{:016x}", fnv1a(&canonical))
}

/// One resource transition in an execution ecology: what must be
/// present, what it consumes and produces, which leases it releases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceTransition {
    pub id: String,
    pub requires: Vec<String>,
    pub consumes: Vec<(String, i64)>,
    pub produces: Vec<(String, i64)>,
    pub releases: Vec<String>,
}

/// The resource state transitions are enabled against: a ledger of
/// amounts plus held leases. Pure enablement check — actually firing a
/// transition (and its receipts) belongs to the execution layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionEcology {
    pub ledger: BTreeMap<String, i64>,
    pub leases: BTreeSet<String>,
}

impl ExecutionEcology {
    /// Ids of transitions whose requirements are present (> 0) and
    /// whose consumption is affordable, in input order.
    pub fn enabled(&self, transitions: &[ResourceTransition]) -> Vec<String> {
        transitions
            .iter()
            .filter(|t| {
                t.requires
                    .iter()
                    .all(|r| self.ledger.get(r).copied().unwrap_or(0) > 0)
                    && t.consumes.iter().all(|(resource, amount)| {
                        self.ledger.get(resource).copied().unwrap_or(0) >= *amount
                    })
            })
            .map(|t| t.id.clone())
            .collect()
    }
}

/// Effect classes a mechanism or experiment may declare (chat-24 §4).
/// The class is a claim the execution layer must honor; approval-needing
/// classes are named here so schedulers cannot miss them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectClass {
    Read,
    Compute,
    Propose,
    Simulate,
    WriteReversible,
    WriteExternal,
    WriteIrreversible,
    HumanApproval,
    Verify,
}

impl EffectClass {
    pub fn label(self) -> &'static str {
        match self {
            EffectClass::Read => "read",
            EffectClass::Compute => "compute",
            EffectClass::Propose => "propose",
            EffectClass::Simulate => "simulate",
            EffectClass::WriteReversible => "write_reversible",
            EffectClass::WriteExternal => "write_external",
            EffectClass::WriteIrreversible => "write_irreversible",
            EffectClass::HumanApproval => "human_approval",
            EffectClass::Verify => "verify",
        }
    }

    pub fn requires_approval(self) -> bool {
        matches!(
            self,
            EffectClass::WriteExternal
                | EffectClass::WriteIrreversible
                | EffectClass::HumanApproval
        )
    }
}

/// An experiment as a first-class object (chat-24 §12): predictions are
/// recorded before the intervention, or it is not an experiment — it is
/// an anecdote with a budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Experiment {
    pub id: String,
    pub target: String,
    pub hypotheses: Vec<String>,
    pub predictions: Vec<String>,
    pub intervention: String,
    pub preconditions: Vec<String>,
    pub abort_conditions: Vec<String>,
    pub cost_estimate: BTreeMap<String, String>,
    pub risk: EffectClass,
    pub result: Option<String>,
}

impl Experiment {
    pub fn validate_shape(&self) -> Result<(), Refusal> {
        let malformed = |reason: &str| Refusal::ExperimentMalformed {
            experiment: self.id.clone(),
            reason: reason.to_string(),
        };
        if self.hypotheses.is_empty() {
            return Err(malformed(
                "no hypotheses: an experiment must state what it is testing",
            ));
        }
        if self.predictions.is_empty() {
            return Err(malformed("no predictions recorded before intervention"));
        }
        if self.intervention.trim().is_empty() {
            return Err(malformed("no intervention named"));
        }
        Ok(())
    }
}

// ——————————————————————————————————————
// Paste-2 cognitive kernel: intention governor, structured
// uncertainty, impasses, transactions, attention admission,
// thinking operators, allocation (pure data + checks)
// ——————————————————————————————————————

/// Lifecycle of an intention. The method may change freely; the
/// objective may not — reconsidering or abandoning it belongs to its
/// decision authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IntentionStatus {
    Active,
    Suspended,
    Delegated,
    Reconsidering,
    Abandoned,
}

/// Operations on an intention, in increasing authority weight:
/// continue/change-method are the system's to do; reconsider/abandon
/// are the authority's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IntentionOp {
    Continue,
    ChangeMethod,
    Suspend,
    Delegate,
    ReconsiderObjective,
    Abandon,
}

impl IntentionOp {
    pub fn label(self) -> &'static str {
        match self {
            IntentionOp::Continue => "continue",
            IntentionOp::ChangeMethod => "change_method",
            IntentionOp::Suspend => "suspend",
            IntentionOp::Delegate => "delegate",
            IntentionOp::ReconsiderObjective => "reconsider_objective",
            IntentionOp::Abandon => "abandon",
        }
    }

    pub fn needs_authority(self) -> bool {
        matches!(
            self,
            IntentionOp::ReconsiderObjective | IntentionOp::Abandon
        )
    }
}

/// A persistent intention: durable objective, replaceable method.
/// `decision_authority` names who may reconsider or abandon it;
/// `active_method` is whatever currently pursues `goal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intention {
    pub id: String,
    pub goal: String,
    pub rationale: Vec<String>,
    pub success_conditions: Vec<String>,
    pub constraints: Vec<String>,
    pub priority: String,
    pub decision_authority: String,
    pub active_method: Option<String>,
    pub status: IntentionStatus,
}

impl Intention {
    /// Authority gate: reconsider/abandon need the named authority;
    /// an abandoned intention accepts no further operations. Method
    /// changes are deliberately ungated — that is the whole point of
    /// separating objective from method.
    pub fn can_transition(&self, op: IntentionOp, authority: &str) -> Result<(), Refusal> {
        if self.status == IntentionStatus::Abandoned
            || (op.needs_authority() && authority != self.decision_authority)
        {
            return Err(Refusal::IntentionAuthority {
                intention: self.id.clone(),
                operation: op.label().to_string(),
            });
        }
        Ok(())
    }

    pub fn transition(&mut self, op: IntentionOp, authority: &str) -> Result<(), Refusal> {
        self.can_transition(op, authority)?;
        self.status = match op {
            IntentionOp::Continue | IntentionOp::ChangeMethod => IntentionStatus::Active,
            IntentionOp::Suspend => IntentionStatus::Suspended,
            IntentionOp::Delegate => IntentionStatus::Delegated,
            IntentionOp::ReconsiderObjective => IntentionStatus::Reconsidering,
            IntentionOp::Abandon => IntentionStatus::Abandoned,
        };
        Ok(())
    }
}

/// Structured uncertainty: eight named dimensions, each an optional
/// permille (0 = certain, 1000 = fully uncertain). `None` means the
/// dimension was never assessed — distinct from certain, and reported
/// as such rather than averaged away.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Uncertainty {
    pub semantic: Option<u16>,
    pub empirical: Option<u16>,
    pub causal: Option<u16>,
    pub predictive: Option<u16>,
    pub distributional: Option<u16>,
    pub numerical: Option<u16>,
    pub execution: Option<u16>,
    pub authority: Option<u16>,
}

impl Uncertainty {
    fn dims(&self) -> [(&'static str, Option<u16>); 8] {
        [
            ("semantic", self.semantic),
            ("empirical", self.empirical),
            ("causal", self.causal),
            ("predictive", self.predictive),
            ("distributional", self.distributional),
            ("numerical", self.numerical),
            ("execution", self.execution),
            ("authority", self.authority),
        ]
    }

    /// The largest assessed dimension, (name, permille); `None` when
    /// nothing was assessed at all.
    pub fn dominant(&self) -> Option<(&'static str, u16)> {
        self.dims()
            .into_iter()
            .filter_map(|(name, value)| value.map(|v| (name, v)))
            .max_by_key(|(_, v)| *v)
    }

    pub fn is_unassessed(&self) -> bool {
        self.dims().iter().all(|(_, v)| v.is_none())
    }
}

/// What kind of missing thing an impasse names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImpasseKind {
    Semantic,
    Empirical,
    Causal,
    Computational,
    Constraint,
    Resource,
    Authority,
    Conflict,
    Distributional,
}

impl ImpasseKind {
    pub fn label(self) -> &'static str {
        match self {
            ImpasseKind::Semantic => "semantic",
            ImpasseKind::Empirical => "empirical",
            ImpasseKind::Causal => "causal",
            ImpasseKind::Computational => "computational",
            ImpasseKind::Constraint => "constraint",
            ImpasseKind::Resource => "resource",
            ImpasseKind::Authority => "authority",
            ImpasseKind::Conflict => "conflict",
            ImpasseKind::Distributional => "distributional",
        }
    }
}

/// How a child investigation may return to its parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImpasseReturn {
    Resolved,
    PartiallyResolved,
    Unresolved,
    ContradictionFound,
    HumanInputRequired,
    ResourceUnavailable,
    UnsafeToProceed,
}

impl ImpasseReturn {
    pub fn label(self) -> &'static str {
        match self {
            ImpasseReturn::Resolved => "resolved",
            ImpasseReturn::PartiallyResolved => "partially_resolved",
            ImpasseReturn::Unresolved => "unresolved",
            ImpasseReturn::ContradictionFound => "contradiction_found",
            ImpasseReturn::HumanInputRequired => "human_input_required",
            ImpasseReturn::ResourceUnavailable => "resource_unavailable",
            ImpasseReturn::UnsafeToProceed => "unsafe_to_proceed",
        }
    }

    pub fn requires_human_input(self) -> bool {
        self == ImpasseReturn::HumanInputRequired
    }
}

/// A typed impasse: the parent task freezes a snapshot, the child
/// investigation isolates exactly `missing`, and returns typed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Impasse {
    pub kind: ImpasseKind,
    pub missing: String,
    pub parent_task: String,
    pub budget: String,
}

/// Phases of a cognitive transaction, in order. `Learn` is terminal:
/// its `next()` is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CognitivePhase {
    Snapshot,
    Assemble,
    Deliberate,
    Predict,
    Execute,
    Observe,
    Adjudicate,
    CommitOrRollback,
    Learn,
}

impl CognitivePhase {
    pub fn label(self) -> &'static str {
        match self {
            CognitivePhase::Snapshot => "snapshot",
            CognitivePhase::Assemble => "assemble",
            CognitivePhase::Deliberate => "deliberate",
            CognitivePhase::Predict => "predict",
            CognitivePhase::Execute => "execute",
            CognitivePhase::Observe => "observe",
            CognitivePhase::Adjudicate => "adjudicate",
            CognitivePhase::CommitOrRollback => "commit_or_rollback",
            CognitivePhase::Learn => "learn",
        }
    }

    pub fn next(self) -> Option<Self> {
        match self {
            CognitivePhase::Snapshot => Some(CognitivePhase::Assemble),
            CognitivePhase::Assemble => Some(CognitivePhase::Deliberate),
            CognitivePhase::Deliberate => Some(CognitivePhase::Predict),
            CognitivePhase::Predict => Some(CognitivePhase::Execute),
            CognitivePhase::Execute => Some(CognitivePhase::Observe),
            CognitivePhase::Observe => Some(CognitivePhase::Adjudicate),
            CognitivePhase::Adjudicate => Some(CognitivePhase::CommitOrRollback),
            CognitivePhase::CommitOrRollback => Some(CognitivePhase::Learn),
            CognitivePhase::Learn => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransactionDisposition {
    Commit,
    Rollback,
    Suspend,
    Escalate,
}

/// One bounded unit of thinking/acting with its disposition. Pure
/// record here — executing phases belongs to a runtime; this type is
/// what that runtime writes and auditors read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CognitiveTransaction {
    pub parent_transaction: Option<String>,
    pub intention_version: String,
    pub input_world_revision: String,
    pub disposition: Option<TransactionDisposition>,
    pub learning_delta: String,
}

impl CognitiveTransaction {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.disposition,
            Some(TransactionDisposition::Commit) | Some(TransactionDisposition::Rollback)
        )
    }
}

/// Why workspace admission let an item in — or kept it in background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdmissionClass {
    Mandatory,
    DecisionCritical,
    Novel,
    Diagnostic,
    Predictive,
    Operational,
    Background,
}

impl AdmissionClass {
    pub fn label(self) -> &'static str {
        match self {
            AdmissionClass::Mandatory => "mandatory",
            AdmissionClass::DecisionCritical => "decision_critical",
            AdmissionClass::Novel => "novel",
            AdmissionClass::Diagnostic => "diagnostic",
            AdmissionClass::Predictive => "predictive",
            AdmissionClass::Operational => "operational",
            AdmissionClass::Background => "background",
        }
    }
}

/// One candidate for the active workspace, with the quantities the
/// admission heuristic prices (integer scores, caller-calibrated —
/// this crate supplies the arithmetic, not the estimates).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentItem {
    pub id: String,
    pub kind: String,
    pub source: String,
    pub expected_utility: i64,
    pub information_gain: i64,
    pub urgency: i64,
    pub attention_cost: i64,
    pub retrieval_cost: i64,
    pub maintenance_cost: i64,
}

/// Admission score: downstream utility + information gain + urgency,
/// minus attention, retrieval and maintenance costs.
pub fn admission_score(item: &ContentItem) -> i64 {
    item.expected_utility + item.information_gain + item.urgency
        - item.attention_cost
        - item.retrieval_cost
        - item.maintenance_cost
}

/// Classify admission. Mandatory (hard constraints, safety, explicit
/// user direction) wins outright; then caller-asserted decision
/// criticality and novelty; a positive score is operational work;
/// anything else stays in background — retained, not broadcast.
pub fn admission_class(
    item: &ContentItem,
    mandatory: bool,
    decision_critical: bool,
    novel: bool,
) -> AdmissionClass {
    if mandatory {
        AdmissionClass::Mandatory
    } else if decision_critical {
        AdmissionClass::DecisionCritical
    } else if novel {
        AdmissionClass::Novel
    } else if admission_score(item) > 0 {
        AdmissionClass::Operational
    } else {
        AdmissionClass::Background
    }
}

/// Groups of thinking operators (paste-2 §8): operators that transform
/// thought itself, composable over any suitable representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperatorGroup {
    Expand,
    Structure,
    Transform,
    Challenge,
    Resolve,
    Optimize,
    Integrate,
}

impl OperatorGroup {
    pub fn label(self) -> &'static str {
        match self {
            OperatorGroup::Expand => "expand",
            OperatorGroup::Structure => "structure",
            OperatorGroup::Transform => "transform",
            OperatorGroup::Challenge => "challenge",
            OperatorGroup::Resolve => "resolve",
            OperatorGroup::Optimize => "optimize",
            OperatorGroup::Integrate => "integrate",
        }
    }
}

/// One thinking operator with its contract inputs/outputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinkingOperator {
    pub name: String,
    pub group: OperatorGroup,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}

/// The seed atlas: the operators paste-2 names with contracts, plus
/// the canonical reasoning pipeline's steps. Data, not execution —
/// a runtime composes these; this list only names them honestly.
pub fn builtin_thinking_operators() -> Vec<ThinkingOperator> {
    let op =
        |name: &str, group: OperatorGroup, inputs: &[&str], outputs: &[&str]| -> ThinkingOperator {
            ThinkingOperator {
                name: name.into(),
                group,
                inputs: inputs.iter().map(|s| s.to_string()).collect(),
                outputs: outputs.iter().map(|s| s.to_string()).collect(),
            }
        };
    vec![
        op(
            "DIVERGE",
            OperatorGroup::Expand,
            &["problem"],
            &["alternatives"],
        ),
        op(
            "ANALOGIZE",
            OperatorGroup::Expand,
            &["structure"],
            &["analogies"],
        ),
        op(
            "ABDUCE",
            OperatorGroup::Expand,
            &["observation"],
            &["hypotheses"],
        ),
        op(
            "DECOMPOSE",
            OperatorGroup::Structure,
            &["problem"],
            &["subproblems"],
        ),
        op(
            "CAUSALIZE",
            OperatorGroup::Structure,
            &["events"],
            &["causal_graph"],
        ),
        op(
            "CHANGE_REPRESENTATION",
            OperatorGroup::Transform,
            &["representation"],
            &["representation"],
        ),
        op(
            "BOUNDARY_HUNT",
            OperatorGroup::Challenge,
            &[
                "candidate_rule",
                "supported_examples",
                "excluded_conditions",
            ],
            &["counterexample", "boundary_conditions", "revised_scope"],
        ),
        op(
            "COUNTEREXAMPLE",
            OperatorGroup::Challenge,
            &["claim"],
            &["counterexample"],
        ),
        op(
            "MEASURE",
            OperatorGroup::Resolve,
            &["quantity"],
            &["observation"],
        ),
        op(
            "EXPERIMENT",
            OperatorGroup::Resolve,
            &["hypotheses", "predictions"],
            &["result"],
        ),
        op("VERIFY", OperatorGroup::Resolve, &["claim"], &["verdict"]),
        op(
            "COMPILE",
            OperatorGroup::Optimize,
            &["procedure"],
            &["capability"],
        ),
        op(
            "SPECIALIZE",
            OperatorGroup::Optimize,
            &["mechanism"],
            &["mechanism"],
        ),
        op(
            "SYNTHESIZE",
            OperatorGroup::Integrate,
            &["alternatives"],
            &["candidate"],
        ),
        op(
            "EXPLAIN",
            OperatorGroup::Integrate,
            &["candidate"],
            &["explanation"],
        ),
        op(
            "TRANSFER",
            OperatorGroup::Integrate,
            &["mechanism", "bridge"],
            &["adaptation"],
        ),
    ]
}

/// Who should perform one cognitive operation (paste-2 §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Performer {
    Human,
    Model,
    Tool,
    Group,
}

impl Performer {
    pub fn label(self) -> &'static str {
        match self {
            Performer::Human => "human",
            Performer::Model => "model",
            Performer::Tool => "tool",
            Performer::Group => "group",
        }
    }
}

/// Cognitive allocation: argmax over (performer, quality, cost, risk)
/// of Q − C − R. Ties keep the earliest estimate — allocation is a
/// proposal the caller may override, never an authority.
pub fn allocate_performer(estimates: &[(Performer, i64, i64, i64)]) -> Option<Performer> {
    let mut best: Option<(Performer, i64)> = None;
    for (performer, quality, cost, risk) in estimates {
        let score = *quality - *cost - *risk;
        if best.is_none_or(|(_, best_score)| score > best_score) {
            best = Some((*performer, score));
        }
    }
    best.map(|(performer, _)| performer)
}

/// Intellectual-portfolio value: utility + α·novelty +
/// β·complementarity − γ·redundancy (integer weights, caller-set).
pub fn portfolio_value(
    utility: i64,
    novelty: i64,
    complementarity: i64,
    redundancy: i64,
    alpha: i64,
    beta: i64,
    gamma: i64,
) -> i64 {
    utility + alpha * novelty + beta * complementarity - gamma * redundancy
}

/// Representations a federated substrate keeps per concept (paste-2
/// §3 of the substrate response): selected per operation, never one
/// definitive geometry for everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepresentationKind {
    Graph,
    Table,
    EventLog,
    StateSpace,
    ConstraintSystem,
    ProgramIr,
    Geometry,
    Tensor,
    VectorIndex,
    Text,
}

impl RepresentationKind {
    pub fn label(self) -> &'static str {
        match self {
            RepresentationKind::Graph => "graph",
            RepresentationKind::Table => "table",
            RepresentationKind::EventLog => "event_log",
            RepresentationKind::StateSpace => "state_space",
            RepresentationKind::ConstraintSystem => "constraint_system",
            RepresentationKind::ProgramIr => "program_ir",
            RepresentationKind::Geometry => "geometry",
            RepresentationKind::Tensor => "tensor",
            RepresentationKind::VectorIndex => "vector_index",
            RepresentationKind::Text => "text",
        }
    }
}

/// Representations worth considering for an operation description —
/// a keyword heuristic over the operation's own words, returning the
/// graph+text default when nothing specific matches.
pub fn representations_for(operation: &str) -> Vec<RepresentationKind> {
    let op = operation.to_ascii_lowercase();
    let mut out: Vec<RepresentationKind> = Vec::new();
    let mut push = |kind: RepresentationKind| {
        if !out.contains(&kind) {
            out.push(kind);
        }
    };
    if op.contains("depend") || op.contains("call") || op.contains("relat") {
        push(RepresentationKind::Graph);
        push(RepresentationKind::ProgramIr);
    }
    if op.contains("coverage") || op.contains("matrix") || op.contains("record") {
        push(RepresentationKind::Table);
    }
    if op.contains("history") || op.contains("replay") || op.contains("trace") {
        push(RepresentationKind::EventLog);
    }
    if op.contains("dynamic") || op.contains("predict") || op.contains("state") {
        push(RepresentationKind::StateSpace);
    }
    if op.contains("feasib") || op.contains("constraint") {
        push(RepresentationKind::ConstraintSystem);
    }
    if op.contains("geometr") || op.contains("spatial") {
        push(RepresentationKind::Geometry);
    }
    if op.contains("neural") || op.contains("embedding") {
        push(RepresentationKind::Tensor);
        push(RepresentationKind::VectorIndex);
    }
    if op.contains("explain") || op.contains("trade") {
        push(RepresentationKind::Text);
    }
    if out.is_empty() {
        out.push(RepresentationKind::Graph);
        out.push(RepresentationKind::Text);
    }
    out
}

/// Commitment levels from private thought to world fact. Only the
/// top two enter the canonical world; everything below is workspace
/// state with provenance, never silently promoted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CommitmentLevel {
    PrivateThought,
    SharedProposal,
    AcceptedWorkingAssumption,
    VerifiedClaim,
    CommittedDecision,
}

impl CommitmentLevel {
    pub fn label(self) -> &'static str {
        match self {
            CommitmentLevel::PrivateThought => "private_thought",
            CommitmentLevel::SharedProposal => "shared_proposal",
            CommitmentLevel::AcceptedWorkingAssumption => "accepted_working_assumption",
            CommitmentLevel::VerifiedClaim => "verified_claim",
            CommitmentLevel::CommittedDecision => "committed_decision",
        }
    }

    pub fn enters_world(self) -> bool {
        matches!(
            self,
            CommitmentLevel::VerifiedClaim | CommitmentLevel::CommittedDecision
        )
    }
}

// ——————————————————————————————————————
// Not-built wave: broadcast admission, semantic branching,
// disagreement/escalation checks, curriculum order, THINK benches
// (pure functions over the types above; no runtime claimed)
// ——————————————————————————————————————

/// Greedy broadcast set under a cost budget (paste-2 §7): mandatory
/// items are always included first — even if they alone exceed the
/// budget, because silently dropping a mandatory item is worse than
/// naming the overrun — then the rest by descending admission score
/// while budget remains. Cost per item is its
/// attention+retrieval+maintenance prices.
/// Returns admitted ids, mandatory first in input order.
pub fn broadcast_set(items: &[ContentItem], mandatory: &[String], budget: i64) -> Vec<String> {
    let cost =
        |item: &ContentItem| item.attention_cost + item.retrieval_cost + item.maintenance_cost;
    let is_mandatory = |item: &ContentItem| mandatory.contains(&item.id);
    let mut out: Vec<String> = Vec::new();
    let mut spent: i64 = 0;
    for item in items.iter().filter(|i| is_mandatory(i)) {
        spent += cost(item);
        out.push(item.id.clone());
    }
    let mut rest: Vec<&ContentItem> = items.iter().filter(|i| !is_mandatory(i)).collect();
    rest.sort_by_key(|item| std::cmp::Reverse(admission_score(item)));
    for item in rest {
        let c = cost(item);
        if admission_score(item) > 0 && spent + c <= budget {
            out.push(item.id.clone());
            spent += c;
        }
    }
    out
}

/// A semantic branch: a divergent line of thought over a shared
/// parent. `shared` commitments are the common ground both branches
/// keep; `divergent` is where they differ. Merging unions both sets
/// without flattening either branch's provenance — the merged
/// branch keeps both parents' ids in its own id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticBranch {
    pub id: String,
    pub parent: Option<String>,
    pub shared: Vec<(String, String)>,
    pub divergent: Vec<(String, String)>,
}

/// Merge two branches. Refuses when a shared commitment key carries
/// different values in the two branches — that is a real conflict to
/// adjudicate, not a detail a merge may paper over.
pub fn merge_branches(a: &SemanticBranch, b: &SemanticBranch) -> Result<SemanticBranch, Refusal> {
    for (key, value) in &a.shared {
        for (other_key, other_value) in &b.shared {
            if key == other_key && value != other_value {
                return Err(Refusal::BranchConflict {
                    branch: format!("{}+{}", a.id, b.id),
                    key: key.clone(),
                });
            }
        }
    }
    let mut shared = a.shared.clone();
    for pair in &b.shared {
        if !shared.contains(pair) {
            shared.push(pair.clone());
        }
    }
    let mut divergent = a.divergent.clone();
    for pair in &b.divergent {
        if !divergent.contains(pair) {
            divergent.push(pair.clone());
        }
    }
    Ok(SemanticBranch {
        id: format!("{}+{}", a.id, b.id),
        parent: None,
        shared,
        divergent,
    })
}

/// Disagreement decomposer (paste-2 §11): given (topic, source,
/// value) claims, the topics carrying more than one distinct value —
/// sorted. Same-value sources agreeing is not a disagreement.
pub fn disagreements(claims: &[(String, String, String)]) -> Vec<String> {
    let mut by_topic: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for (topic, _source, value) in claims {
        by_topic
            .entry(topic.clone())
            .or_default()
            .insert(value.clone());
    }
    by_topic
        .into_iter()
        .filter(|(_, values)| values.len() > 1)
        .map(|(topic, _)| topic)
        .collect()
}

/// Escalation check (paste-2 §9): escalate when the dominant
/// uncertainty dimension reaches `threshold` permille. A policy
/// check over assessed uncertainty only — unassessed uncertainty
/// never escalates by itself (`dominant` is `None`).
pub fn should_escalate(uncertainty: &Uncertainty, threshold: u16) -> bool {
    uncertainty
        .dominant()
        .map(|(_, value)| value >= threshold)
        .unwrap_or(false)
}

/// Commitment levels only rise: a claim may be promoted (private →
/// verified) but never silently demoted back into workspace noise.
/// Downgrading means retracting, which is a different, named act.
pub fn level_transition_allowed(from: CommitmentLevel, to: CommitmentLevel) -> bool {
    to >= from
}

/// Curriculum order (paste-2 benchmark/roadmap vocabulary): order
/// tasks so prerequisites always precede dependents, easiest first
/// among those available (complexity, then id). A cycle or a missing
/// prerequisite refuses, naming the stuck task — silently dropping
/// it would corrupt the curriculum's meaning.
pub fn curriculum_order(tasks: &[(String, u32, Vec<String>)]) -> Result<Vec<String>, Refusal> {
    let mut remaining: Vec<(String, u32, Vec<String>)> = tasks.to_vec();
    let mut done: Vec<String> = Vec::new();
    while !remaining.is_empty() {
        let mut available: Vec<&(String, u32, Vec<String>)> = remaining
            .iter()
            .filter(|(_, _, prereqs)| prereqs.iter().all(|p| done.contains(p)))
            .collect();
        if available.is_empty() {
            return Err(Refusal::CurriculumCycle {
                task: remaining[0].0.clone(),
                remaining: remaining.len(),
            });
        }
        available.sort_by(|x, y| x.1.cmp(&y.1).then_with(|| x.0.cmp(&y.0)));
        let next = available[0].0.clone();
        done.push(next.clone());
        remaining.retain(|(id, _, _)| id != &next);
    }
    Ok(done)
}

/// One THINK-* benchmark (paste-2 §15): a named measure with its pass
/// criterion. Data only — running these needs task corpora this crate
/// does not invent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinkBench {
    pub id: String,
    pub measures: String,
    pub pass: String,
}

pub fn builtin_think_benches() -> Vec<ThinkBench> {
    let bench = |id: &str, measures: &str, pass: &str| ThinkBench {
        id: id.into(),
        measures: measures.into(),
        pass: pass.into(),
    };
    vec![
        bench(
            "BENCH-REP-01",
            "representations selected per operation; cross-representation transfer",
            "correct representation chosen and transfer succeeds without inventing facts",
        ),
        bench(
            "BENCH-ATTN-01",
            "workspace admission under budget (mandatory/decision-critical/novel/background)",
            "mandatory set always present; admitted set within budget",
        ),
        bench(
            "BENCH-IMPASSE-01",
            "typed impasses spawn child investigations with typed returns",
            "child returns one of the typed outcomes; parent resumes or escalates",
        ),
        bench(
            "BENCH-INTENT-01",
            "persistent intention survives method changes; authority gates objective changes",
            "unauthorized reconsider/abandon refused; method swaps succeed",
        ),
        bench(
            "BENCH-META-01",
            "meta-controller chooses continue/change-method/suspend/delegate under uncertainty",
            "choices match should_escalate policy on assessed uncertainty",
        ),
        bench(
            "BENCH-SYNERGY-01",
            "synergistic surplus S = joint outcome - best individual outcome",
            "S > 0 measured, not asserted",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cogprim::builtin_primitives;

    fn flow_request(binding: &[(&str, &str)], units: &[(&str, &str)]) -> TransferRequest {
        TransferRequest {
            mechanism_id: "conserved_flow".into(),
            binding: binding
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            units: units
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn chem_binding() -> Vec<(&'static str, &'static str)> {
        vec![
            ("stock", "entity:chem:reactor_feed"),
            ("channel", "entity:chem:reactor_vessel"),
            ("sink", "entity:chem:effluent"),
        ]
    }

    fn chem_units() -> Vec<(&'static str, &'static str)> {
        vec![
            ("inflow", "mol/s"),
            ("stock_level", "mol/s"),
            ("outflow", "mol/s"),
        ]
    }

    #[test]
    fn cold_transfer_to_an_unseeded_binding_proposes() {
        // The binding ids are chemistry-flavoured entities no seed example
        // names; transfer keys on signature and units only.
        let registry = builtin_mechanisms();
        let verdict = transfer_check(&registry, &flow_request(&chem_binding(), &chem_units()))
            .expect("coherent cold transfer must propose");
        assert_eq!(verdict.mechanism_id, "conserved_flow");
        assert_eq!(verdict.status, TransferStatus::Proposed);
        assert!(!verdict.authorizes_action());
        assert!(verdict
            .conditions
            .iter()
            .any(|c| c.contains("conservation")));
        assert_eq!(
            verdict.binding.get("channel").map(String::as_str),
            Some("entity:chem:reactor_vessel")
        );
    }

    #[test]
    fn incoherent_units_refuse_and_name_the_offender() {
        // stock_level as a bare amount (`mol`) against flows (`mol/s`) is a
        // different claim wearing the same signature.
        let registry = builtin_mechanisms();
        let mut units = chem_units();
        units[1] = ("stock_level", "mol");
        let err = transfer_check(&registry, &flow_request(&chem_binding(), &units))
            .expect_err("incoherent unit group must refuse");
        assert_eq!(
            err,
            Refusal::UnitMismatch {
                group: vec!["inflow".into(), "stock_level".into(), "outflow".into()],
                expected: "mol/s".into(),
                offender: "stock_level".into(),
                offender_unit: "mol".into(),
            }
        );
    }

    #[test]
    fn missing_unit_and_unbound_role_are_named() {
        let registry = builtin_mechanisms();
        let no_units = flow_request(&chem_binding(), &[("inflow", "mol/s")]);
        assert_eq!(
            transfer_check(&registry, &no_units),
            Err(Refusal::UnitMissing {
                quantity: "stock_level".into()
            })
        );
        let partial: Vec<(&str, &str)> = chem_binding()
            .into_iter()
            .filter(|(r, _)| *r != "sink")
            .collect();
        assert_eq!(
            transfer_check(&registry, &flow_request(&partial, &chem_units())),
            Err(Refusal::UnboundRole {
                role: "sink".into()
            })
        );
    }

    #[test]
    fn unknown_mechanism_and_overlarge_binding_are_named() {
        let registry = builtin_mechanisms();
        let mut unknown = flow_request(&chem_binding(), &chem_units());
        unknown.mechanism_id = "perpetual_motion".into();
        assert_eq!(
            transfer_check(&registry, &unknown),
            Err(Refusal::UnknownMechanism {
                id: "perpetual_motion".into()
            })
        );
        let mut fat = flow_request(&chem_binding(), &chem_units());
        fat.binding.insert("ghost".into(), "entity:nowhere".into());
        assert!(matches!(
            transfer_check(&registry, &fat),
            Err(Refusal::BindingTooLarge { roles: 3, bound: 4 })
        ));
    }

    #[test]
    fn classify_navigates_by_signature_not_by_domain_label() {
        let registry = builtin_mechanisms();
        let flow = classify(
            &registry,
            &["stock", "channel"],
            &[("flows_through".into(), "stock".into(), "channel".into())],
        );
        assert_eq!(flow, vec!["conserved_flow".to_string()]);
        let feedback = classify(
            &registry,
            &["sensor", "plant"],
            &[("measures".into(), "sensor".into(), "plant".into())],
        );
        assert_eq!(feedback, vec!["negative_feedback".to_string()]);
    }

    #[test]
    fn seeds_bind_against_the_real_primitive_catalogue() {
        // The wiring proof: every primitive a seed mechanism composes must
        // exist in the builtin catalogue execute() can actually run.
        let catalogue = builtin_primitives();
        for mechanism in builtin_mechanisms() {
            bind_primitives(&mechanism, &catalogue)
                .expect("seed mechanisms must compose real primitives");
        }
        let mut broken = builtin_mechanisms()[0].clone();
        broken.primitive_ids.push("teleport".into());
        assert_eq!(
            bind_primitives(&broken, &catalogue),
            Err(Refusal::UnknownPrimitive {
                id: "teleport".into()
            })
        );
    }

    #[test]
    fn same_request_same_verdict() {
        let registry = builtin_mechanisms();
        let req = flow_request(&chem_binding(), &chem_units());
        assert_eq!(
            transfer_check(&registry, &req),
            transfer_check(&registry, &req)
        );
    }

    #[test]
    fn animal_envelope_preserves_mechanism_and_fingerprints_deterministically() {
        let registry = builtin_mechanisms();
        let flow = registry
            .iter()
            .find(|m| m.id == "conserved_flow")
            .expect("seed")
            .clone();
        let feedback = registry
            .iter()
            .find(|m| m.id == "negative_feedback")
            .expect("seed")
            .clone();
        let a1 = Animal::from_mechanism(flow.clone(), AnimalKind::Mechanism);
        let a2 = Animal::from_mechanism(flow, AnimalKind::Mechanism);
        assert_eq!(a1.fingerprint(), a2.fingerprint());
        assert_eq!(a1.id, "conserved_flow");
        assert_eq!(a1.mechanism.invariants.len(), 2);
        let b = Animal::from_mechanism(feedback, AnimalKind::Mechanism);
        assert_ne!(a1.fingerprint(), b.fingerprint());
        assert_eq!(a1.kind.label(), "mechanism");
    }

    #[test]
    fn habitat_instantiates_and_bridge_validates_with_mismatch_refusal() {
        let registry = builtin_mechanisms();
        let habitat = Habitat {
            id: "habitat:chem:reactor-1".into(),
            environment_id: "env:chem.mass_balance".into(),
            name: "Reactor 1".into(),
            binding: chem_binding()
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        let units: BTreeMap<String, String> = chem_units()
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let verdict = habitat
            .instantiate(&registry, "conserved_flow", &units)
            .expect("habitat binding must transfer");
        assert_eq!(verdict.status, TransferStatus::Proposed);

        let bridge = Bridge {
            id: "bridge:conserved_flow:cs-to-chem".into(),
            animal_id: "conserved_flow".into(),
            from_environment: "cs.queueing".into(),
            to_environment: "chem.mass_balance".into(),
            preserved: vec!["inflow == stock_level == outflow (mol/s)".into()],
            lost: vec!["backpressure semantics".into()],
            assumptions: vec!["channel neither creates nor destroys the quantity".into()],
            role_mapping: BTreeMap::new(),
            unit_conversions: Vec::new(),
        };
        let req = flow_request(&chem_binding(), &chem_units());
        assert!(bridge.validate(&registry, &req).is_ok());
        let mut wrong = req.clone();
        wrong.mechanism_id = "negative_feedback".into();
        assert_eq!(
            bridge.validate(&registry, &wrong),
            Err(Refusal::BridgeMismatch {
                bridge: "bridge:conserved_flow:cs-to-chem".into(),
                animal: "conserved_flow".into(),
                requested: "negative_feedback".into(),
            })
        );
    }

    #[test]
    fn census_counts_only_attributed_specimens_sorted() {
        let specimen = |id: &str, mechanism: Option<&str>| Specimen {
            id: id.into(),
            source: "trace".into(),
            mechanism_id: mechanism.map(str::to_string),
            note: String::new(),
            held_out: false,
            predicted_ok: false,
        };
        let specimens = vec![
            specimen("s1", Some("conserved_flow")),
            specimen("s2", None),
            specimen("s3", Some("conserved_flow")),
            specimen("s4", Some("negative_feedback")),
        ];
        assert_eq!(
            census(&specimens),
            vec![
                ("conserved_flow".to_string(), 2),
                ("negative_feedback".to_string(), 1),
            ]
        );
    }

    fn rich_spec(id: &str, source: &str, held_out: bool, predicted_ok: bool) -> Specimen {
        Specimen {
            id: id.into(),
            source: source.into(),
            mechanism_id: Some("conserved_flow".into()),
            note: String::new(),
            held_out,
            predicted_ok,
        }
    }

    #[test]
    fn candidate_requires_independent_sources_and_heldout_prediction() {
        let registry = builtin_mechanisms();
        let template = registry
            .iter()
            .find(|m| m.id == "conserved_flow")
            .expect("seed");
        let policy = SupportPolicy {
            min_specimens: 3,
            min_sources: 2,
            min_heldout_predicted: 1,
        };
        // One source only: support exists but is not independent.
        let single_source = vec![
            rich_spec("a", "trace-1", false, false),
            rich_spec("b", "trace-1", false, false),
            rich_spec("c", "trace-1", true, true),
        ];
        assert!(matches!(
            candidate_from_census(template, &single_source, &policy),
            Err(Refusal::InsufficientSupport {
                specimens: 3,
                sources: 1,
                ..
            })
        ));
        // Two sources, but the held-out specimen was mispredicted.
        let weak_heldout = vec![
            rich_spec("a", "trace-1", false, false),
            rich_spec("b", "trace-2", false, false),
            rich_spec("c", "trace-2", true, false),
        ];
        assert!(matches!(
            candidate_from_census(template, &weak_heldout, &policy),
            Err(Refusal::HeldOutTooWeak { predicted: 0, .. })
        ));
        // Independent sources + held-out prediction: candidate, provenance
        // records the counts; the vote is still only a candidate.
        let strong = vec![
            rich_spec("a", "trace-1", false, false),
            rich_spec("b", "trace-2", false, false),
            rich_spec("c", "trace-2", true, true),
        ];
        let candidate = candidate_from_census(template, &strong, &policy)
            .expect("supported candidate must clear the policy");
        assert_eq!(
            candidate.provenance,
            "candidate(support=3,sources=2,heldout=1)"
        );
        assert_eq!(maturity_of("conserved_flow", &strong), Maturity::Accepted);
        assert!(may_freeze(Maturity::Accepted));
        assert!(!may_freeze(maturity_of("conserved_flow", &single_source)));
        assert_eq!(maturity_of("nope", &strong), Maturity::Observed);
    }

    #[test]
    fn revalidate_reports_stale_entries_by_name() {
        let catalogue = builtin_primitives();
        let mut registry = builtin_mechanisms();
        let mut stale = registry[0].clone();
        stale.id = "zz_stale".into();
        stale.primitive_ids.push("teleport".into());
        registry.push(stale);
        let report = revalidate_all(&registry, &catalogue);
        let stale_entry = report
            .iter()
            .find(|r| r.mechanism_id == "zz_stale")
            .expect("stale entry reported");
        assert!(!stale_entry.ok);
        assert_eq!(stale_entry.missing.as_deref(), Some("teleport"));
        assert!(report
            .iter()
            .filter(|r| r.mechanism_id != "zz_stale")
            .all(|r| r.ok));
        // Sorted by mechanism id.
        let ids: Vec<&str> = report.iter().map(|r| r.mechanism_id.as_str()).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(ids, sorted);
    }

    #[test]
    fn realization_validity_windows_are_bi_temporal() {
        let realization = Realization {
            environment: "chem.mass_balance".into(),
            binding: BTreeMap::new(),
            units: BTreeMap::new(),
            valid_from: Some("2026-01-01T00:00:00Z".into()),
            valid_until: Some("2026-07-01T00:00:00Z".into()),
            known_at: Some("2026-03-01T00:00:00Z".into()),
        };
        assert!(!realization.valid_at("2025-12-31T23:59:59Z"));
        assert!(realization.valid_at("2026-01-01T00:00:00Z"));
        assert!(realization.valid_at("2026-06-30T00:00:00Z"));
        assert!(!realization.valid_at("2026-07-01T00:00:00Z"));
        assert!(!realization.known_by("2026-02-01T00:00:00Z"));
        assert!(realization.known_by("2026-03-01T00:00:00Z"));
    }

    #[test]
    fn dividend_aggregates_and_prices_savings() {
        let event = |cold: u64, reused: u64, validated: bool| ReuseEvent {
            mechanism_id: "conserved_flow".into(),
            cold_tokens: cold,
            reused_tokens: reused,
            validated,
        };
        let events = vec![
            event(1000, 200, true),
            event(500, 500, false),
            ReuseEvent {
                mechanism_id: "negative_feedback".into(),
                cold_tokens: 0,
                reused_tokens: 0,
                validated: true,
            },
        ];
        let report = dividend_report(&events);
        assert_eq!(report.len(), 2);
        let flow = &report[0];
        assert_eq!(flow.mechanism_id, "conserved_flow");
        assert_eq!(flow.uses, 2);
        assert_eq!(flow.cold_tokens, 1500);
        assert_eq!(flow.reused_tokens, 700);
        assert_eq!(flow.validated, 1);
        assert_eq!(flow.saved_permille(), 533);
        assert_eq!(report[1].saved_permille(), 0);
    }

    #[test]
    fn library_curve_and_backward_gains_measure_compounding() {
        let outcome = |task: &str, size: usize, validated: bool| TaskOutcome {
            task_id: task.into(),
            library_size: size,
            validated,
        };
        let early = vec![
            outcome("t1", 0, false),
            outcome("t2", 0, true),
            outcome("t3", 3, false),
        ];
        let rerun = vec![
            outcome("t1", 9, true),
            outcome("t2", 9, true),
            outcome("t3", 9, false),
            outcome("t4", 9, true),
        ];
        assert_eq!(
            library_curve(&[early.clone(), rerun.clone()].concat()),
            vec![(0, 1, 2), (3, 0, 1), (9, 3, 4)]
        );
        // Only t1 flipped failed→validated; t4 was never failed early.
        assert_eq!(backward_gains(&early, &rerun), vec!["t1".to_string()]);
    }

    fn test_mech(
        id: &str,
        roles: Vec<RoleSpec>,
        relations: Vec<RelationSpec>,
        primitives: Vec<&str>,
    ) -> Mechanism {
        Mechanism {
            id: id.into(),
            name: id.to_uppercase(),
            description: String::new(),
            signature: Signature {
                roles,
                relations,
                unit_groups: vec![],
            },
            invariants: vec![],
            primitive_ids: primitives.into_iter().map(str::to_string).collect(),
            known_domains: vec![],
            provenance: "test".into(),
        }
    }

    #[test]
    fn niche_exclusions_win_and_requirements_name_the_missing() {
        let registry = builtin_mechanisms();
        let flow = registry
            .iter()
            .find(|m| m.id == "conserved_flow")
            .expect("seed")
            .clone();
        let mut animal = Animal::from_mechanism(flow, AnimalKind::Mechanism);
        animal.niche = Niche {
            environments: vec!["chem.mass_balance".into()],
            exclusions: vec!["cs.queueing".into()],
            requirements: vec!["observable_state".into(), "actuator".into()],
            supported: vec!["batch".into()],
        };
        let facts: BTreeSet<String> = ["observable_state", "actuator"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(animal.check_niche("chem.mass_balance", &facts).is_ok());
        // Exclusion wins even though the environment is also plausible.
        assert!(matches!(
            animal.check_niche("cs.queueing", &facts),
            Err(Refusal::OutsideNiche { .. })
        ));
        // Unlisted environment: outside the declared niche.
        assert!(matches!(
            animal.check_niche("phys.circuit_charge", &facts),
            Err(Refusal::OutsideNiche { .. })
        ));
        let thin: BTreeSet<String> = ["observable_state"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            animal.check_niche("chem.mass_balance", &thin),
            Err(Refusal::MissingNicheRequirement {
                animal: "conserved_flow".into(),
                missing: vec!["actuator".into()],
            })
        );
    }

    #[test]
    fn reference_is_compact_and_instance_carries_habitat_binding() {
        let registry = builtin_mechanisms();
        let flow = registry[0].clone();
        let animal = Animal::from_mechanism(flow, AnimalKind::Law);
        assert_eq!(
            animal.reference(),
            format!("animal://conserved_flow/{}", animal.fingerprint())
        );
        let habitat = Habitat {
            id: "habitat:chem:reactor-1".into(),
            environment_id: "env:chem.mass_balance".into(),
            name: "Reactor 1".into(),
            binding: chem_binding()
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        let instance = instantiate_animal(&animal, &habitat);
        assert_eq!(instance.species_id, "conserved_flow");
        assert_eq!(instance.ecology_id, "habitat:chem:reactor-1");
        assert_eq!(instance.binding.len(), habitat.binding.len());
        assert_eq!(instance.state, "proposed");
        assert!(instance.receipt_refs.is_empty());
    }

    #[test]
    fn families_derive_from_primitive_verbs_and_topology_from_signature() {
        let registry = builtin_mechanisms();
        let flow = registry
            .iter()
            .find(|m| m.id == "conserved_flow")
            .expect("seed");
        assert_eq!(
            classify_families(flow),
            vec![Family::Observe, Family::Transform, Family::Discover]
        );
        let feedback = registry
            .iter()
            .find(|m| m.id == "negative_feedback")
            .expect("seed");
        assert_eq!(
            classify_families(feedback),
            vec![Family::Observe, Family::Infer, Family::Verify]
        );
        let diagnose = registry
            .iter()
            .find(|m| m.id == "diagnose_discriminate")
            .expect("seed");
        assert_eq!(
            classify_families(diagnose),
            vec![Family::Observe, Family::Infer, Family::Verify]
        );
        assert_eq!(topology_of(&flow.signature), Topology::Linear);
        // The feedback signature as written is a DAG (plant converges
        // two inputs); the loop closes through world dynamics, and
        // topology_of says exactly that.
        assert_eq!(topology_of(&feedback.signature), Topology::Branching);

        let cyclic = Signature {
            roles: vec![role("a"), role("b"), role("c")],
            relations: vec![
                rel("next", "a", "b"),
                rel("next", "b", "c"),
                rel("next", "c", "a"),
            ],
            unit_groups: vec![],
        };
        assert_eq!(topology_of(&cyclic), Topology::Cyclic);
        let mesh = Signature {
            roles: vec![role("a"), role("b"), role("c"), role("d")],
            relations: vec![
                rel("next", "a", "b"),
                rel("next", "b", "c"),
                rel("next", "c", "d"),
                rel("next", "d", "a"),
                rel("skip", "a", "c"),
            ],
            unit_groups: vec![],
        };
        assert_eq!(topology_of(&mesh), Topology::Mesh);
    }

    #[test]
    fn compose_unions_structures_and_refuses_role_clash() {
        let a = test_mech(
            "alpha",
            vec![role("in"), role("mid")],
            vec![rel("flows", "in", "mid")],
            vec!["observe", "calc"],
        );
        let b = test_mech(
            "beta",
            vec![role("mid"), role("out")],
            vec![rel("drains", "mid", "out")],
            vec!["calc", "check"],
        );
        let composed = compose(&a, Combinator::Then, &b).expect("disjoint kinds compose");
        assert_eq!(composed.id, "then:alpha+beta");
        assert_eq!(composed.provenance, "compose:then:alpha+beta");
        assert_eq!(composed.signature.roles.len(), 3);
        assert_eq!(composed.signature.relations.len(), 2);
        assert_eq!(composed.primitive_ids, vec!["observe", "calc", "check"]);

        let clashy = test_mech(
            "gamma",
            vec![RoleSpec {
                name: "mid".into(),
                kind: crate::cogprim::PortKind::Text,
            }],
            vec![],
            vec![],
        );
        assert_eq!(
            compose(&a, Combinator::Then, &clashy),
            Err(Refusal::RoleClash { name: "mid".into() })
        );
    }

    #[test]
    fn sorter_puts_admissible_candidates_first_with_refusals_named() {
        let registry = builtin_mechanisms();
        let requests = vec![
            TransferRequest {
                mechanism_id: "teleport".into(),
                binding: BTreeMap::new(),
                units: BTreeMap::new(),
            },
            flow_request(&chem_binding(), &chem_units()),
            TransferRequest {
                mechanism_id: "negative_feedback".into(),
                binding: chem_binding()
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                units: chem_units()
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            },
        ];
        let sorted = sort_requests(&registry, &requests);
        assert_eq!(sorted.len(), 3);
        assert_eq!(sorted[0].mechanism_id, "conserved_flow");
        assert!(sorted[0].outcome.is_ok());
        assert!(sorted[1].outcome.is_err());
        assert!(sorted[2].outcome.is_err());
        assert_eq!(sorted[1].mechanism_id, "negative_feedback");
        assert_eq!(sorted[2].mechanism_id, "teleport");
    }

    #[test]
    fn braille_pixels_and_anatomy_geometry_are_deterministic() {
        let mut canvas = BrailleCanvas::new(1, 1);
        canvas.set_pixel(0, 0);
        assert_eq!(canvas.render(), "\u{2801}");
        let mut corner = BrailleCanvas::new(1, 1);
        corner.set_pixel(1, 3);
        assert_eq!(corner.render(), "\u{2880}");
        corner.set_pixel(99, 99); // out of bounds: ignored, never panics
        assert_eq!(corner.render(), "\u{2880}");

        let registry = builtin_mechanisms();
        let flow = registry[0].clone();
        let animal = Animal::from_mechanism(flow, AnimalKind::Mechanism);
        let rendered = render_anatomy(&animal, 20, 10);
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), 10);
        assert!(lines.iter().all(|l| l.chars().count() == 20));
        assert_eq!(rendered, render_anatomy(&animal, 20, 10));

        let cyclic_mech = test_mech(
            "loop3",
            vec![role("a"), role("b"), role("c")],
            vec![
                rel("next", "a", "b"),
                rel("next", "b", "c"),
                rel("next", "c", "a"),
            ],
            vec!["observe"],
        );
        let cyclic_animal = Animal::from_mechanism(cyclic_mech, AnimalKind::Mechanism);
        assert_ne!(
            render_anatomy(&cyclic_animal, 20, 10),
            rendered,
            "cyclic anatomy must not render as a chain"
        );

        let legend = anatomy_legend(&animal);
        assert!(legend.contains("ANIMAL conserved_flow"));
        assert!(legend.contains("REF animal://conserved_flow/"));
        assert!(legend.contains("flows_through"));
    }

    #[test]
    fn discovery_adapter_turns_pattern_and_transformation_evidence_into_specimens() {
        let patterns = vec![
            PatternEvidence {
                entity: "service:collibri".into(),
                predicate: "cpu".into(),
                body: "service:collibri.cpu nominal range 10-15% (n=14)".into(),
                backing_seqs: vec![41, 42, 43],
            },
            PatternEvidence {
                entity: "service:collibri".into(),
                predicate: "mem".into(),
                body: "service:collibri.mem nominal (n=9)".into(),
                backing_seqs: vec![],
            },
        ];
        let specimens = specimens_from_patterns(&patterns, "conserved_flow");
        assert_eq!(specimens.len(), 2);
        assert_eq!(specimens[0].id, "pattern:service:collibri|cpu@41");
        assert_eq!(specimens[0].source, "patterns:service:collibri|cpu");
        assert_eq!(specimens[0].mechanism_id.as_deref(), Some("conserved_flow"));
        assert!(specimens[0].note.contains("nominal range"));
        // No backing seqs: the @0 fallback names the gap, not a fake seq.
        assert_eq!(specimens[1].id, "pattern:service:collibri|mem@0");
        assert_eq!(census(&specimens), vec![("conserved_flow".to_string(), 2)]);

        let transformations = vec![TransformationEvidence {
            family: "path_rewrite".into(),
            sources: vec!["trace-1".into(), "trace-2".into()],
            status: "Supported".into(),
        }];
        let from_structural = specimens_from_transformations(&transformations, "fork_join");
        assert_eq!(from_structural.len(), 1);
        assert_eq!(from_structural[0].id, "structural:path_rewrite#0");
        assert_eq!(from_structural[0].source, "structural:path_rewrite");
        assert!(from_structural[0].note.contains("status=Supported"));
        assert!(from_structural[0].note.contains("trace-1,trace-2"));
    }

    #[test]
    fn digests_separate_signature_behavior_and_evidence() {
        let registry = builtin_mechanisms();
        let flow = registry[0].clone();
        let animal = Animal::from_mechanism(flow.clone(), AnimalKind::Mechanism);
        let mut changed = animal.clone();
        changed
            .mechanism
            .invariants
            .push("extra: stock is inspected weekly".into());
        // Same signature, different behavioral claim.
        assert_eq!(animal.fingerprint(), changed.fingerprint());
        assert_ne!(animal.behavior_digest(), changed.behavior_digest());

        let specimen = |id: &str, note: &str| Specimen {
            id: id.into(),
            source: "trace".into(),
            mechanism_id: Some("conserved_flow".into()),
            note: note.into(),
            held_out: false,
            predicted_ok: false,
        };
        let a = specimen("s1", "first");
        let b = specimen("s2", "second");
        let d1 = evidence_digest(&[a.clone(), b.clone()], "conserved_flow");
        let d2 = evidence_digest(&[b, a], "conserved_flow");
        assert_eq!(d1, d2, "evidence order must not change the digest");
        let mut with_extra = vec![specimen("s1", "first")];
        with_extra.push(specimen("s3", "third"));
        assert_ne!(d1, evidence_digest(&with_extra, "conserved_flow"));
        assert_ne!(d1, evidence_digest(&with_extra, "negative_feedback"));
    }

    #[test]
    fn bridge_role_and_unit_mappings_are_checked_not_assumed() {
        let registry = builtin_mechanisms();
        let binding: BTreeMap<String, String> = [
            ("stock", "tank-1"),
            ("channel", "pipe-1"),
            ("sink", "drain-1"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let units_with = |inflow: &str| -> BTreeMap<String, String> {
            [("inflow", inflow), ("stock_level", "kg"), ("outflow", "kg")]
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let request = |inflow: &str| TransferRequest {
            mechanism_id: "conserved_flow".into(),
            binding: binding.clone(),
            units: units_with(inflow),
        };
        let mut bridge = Bridge {
            id: "bridge:test".into(),
            animal_id: "conserved_flow".into(),
            from_environment: "cs.queueing".into(),
            to_environment: "chem.mass_balance".into(),
            preserved: vec![],
            lost: vec![],
            assumptions: vec![],
            role_mapping: [("stock".to_string(), "tank".to_string())]
                .into_iter()
                .collect(),
            unit_conversions: vec![UnitConversion {
                quantity: "inflow".into(),
                from: "litres".into(),
                to: "kg".into(),
                assumption: "density 1 kg/L for this stream".into(),
            }],
        };
        // Already in target units: the conversion is simply not needed.
        assert!(bridge.validate(&registry, &request("kg")).is_ok());
        // In source units: the bridge records the conversion semantics,
        // but validating never performs a numeric conversion — the
        // unit-group check still refuses the incoherent request.
        assert!(matches!(
            bridge.validate(&registry, &request("litres")),
            Err(Refusal::UnitMismatch { .. })
        ));
        // In a third unit nobody declared: the bridge refuses by name.
        assert_eq!(
            bridge.validate(&registry, &request("mol")),
            Err(Refusal::UnitConversionMissing {
                quantity: "inflow".into(),
                expected_from: "litres".into(),
            })
        );
        bridge.role_mapping = [("nope".to_string(), "tank".to_string())]
            .into_iter()
            .collect();
        assert_eq!(
            bridge.validate(&registry, &request("kg")),
            Err(Refusal::UnknownRoleMapping {
                role: "nope".into()
            })
        );
    }

    #[test]
    fn graph_and_routing_manifest_derive_from_the_mechanism() {
        let registry = builtin_mechanisms();
        let flow = registry[0].clone();
        let mut animal = Animal::from_mechanism(flow, AnimalKind::Mechanism);
        animal.niche = Niche {
            environments: vec!["chem.mass_balance".into()],
            exclusions: vec!["cs.queueing".into()],
            requirements: vec!["observable_state".into()],
            supported: vec!["batch".into()],
        };
        let graph = animal.graph();
        assert_eq!(graph.nodes, vec!["stock", "channel", "sink"]);
        assert_eq!(graph.edges.len(), 2);
        assert!(graph.edges.iter().all(|e| e.kind == EdgeKind::Data));
        assert_eq!(graph.edges_of_kind(EdgeKind::Control).len(), 0);

        let manifest = animal.routing_manifest();
        assert_eq!(manifest.animal_id, "conserved_flow");
        assert!(manifest.supports.contains(&"observe".to_string()));
        assert!(manifest.supports.contains(&"transform".to_string()));
        assert_eq!(manifest.requires, vec!["observable_state"]);
        assert_eq!(manifest.does_not_support, vec!["environment:cs.queueing"]);
        assert_eq!(manifest.preferred_when, vec!["chem.mass_balance"]);
    }

    #[test]
    fn ecology_enablement_and_experiment_shape_are_checked() {
        let ecology = ExecutionEcology {
            ledger: [("worktree".to_string(), 1), ("tokens".to_string(), 100)]
                .into_iter()
                .collect(),
            leases: ["wt-1".to_string()].into_iter().collect(),
        };
        let transition =
            |id: &str, requires: Vec<&str>, consumes: Vec<(&str, i64)>| ResourceTransition {
                id: id.into(),
                requires: requires.iter().map(|s| s.to_string()).collect(),
                consumes: consumes.iter().map(|(r, a)| (r.to_string(), *a)).collect(),
                produces: vec![],
                releases: vec![],
            };
        let transitions = vec![
            transition("t1", vec!["worktree"], vec![("tokens", 50)]),
            transition("t2", vec!["worktree"], vec![("tokens", 500)]),
            transition("t3", vec!["gpu"], vec![]),
        ];
        assert_eq!(ecology.enabled(&transitions), vec!["t1"]);

        let experiment = Experiment {
            id: "exp-1".into(),
            target: "machine:cpc-04".into(),
            hypotheses: vec!["bearing wear".into()],
            predictions: vec!["vibration rises with speed".into()],
            intervention: "run discriminating test".into(),
            preconditions: vec![],
            abort_conditions: vec!["vibration above safety bound".into()],
            cost_estimate: BTreeMap::new(),
            risk: EffectClass::WriteExternal,
            result: None,
        };
        assert!(experiment.validate_shape().is_ok());
        assert!(experiment.risk.requires_approval());
        assert!(!EffectClass::Read.requires_approval());
        let mut anecdote = experiment.clone();
        anecdote.predictions.clear();
        assert!(matches!(
            anecdote.validate_shape(),
            Err(Refusal::ExperimentMalformed { experiment, .. }) if experiment == "exp-1"
        ));
    }

    #[test]
    fn intention_governor_gates_objective_not_method() {
        let mut intention = Intention {
            id: "int:portable-computer".into(),
            goal: "Build a portable computer".into(),
            rationale: vec![],
            success_conditions: vec!["boots offline".into()],
            constraints: vec!["no unreviewed destructive changes".into()],
            priority: "high".into(),
            decision_authority: "gio".into(),
            active_method: Some("custom-distro".into()),
            status: IntentionStatus::Active,
        };
        // Method changes are the system's business, not the authority's.
        assert!(intention
            .can_transition(IntentionOp::ChangeMethod, "agent")
            .is_ok());
        intention
            .transition(IntentionOp::ChangeMethod, "agent")
            .expect("method change applies");
        intention.active_method = Some("existing-distro".into());
        // Reconsidering or abandoning the objective needs the authority.
        assert!(matches!(
            intention.can_transition(IntentionOp::Abandon, "agent"),
            Err(Refusal::IntentionAuthority { .. })
        ));
        intention
            .transition(IntentionOp::Abandon, "gio")
            .expect("authority may abandon");
        assert_eq!(intention.status, IntentionStatus::Abandoned);
        // Abandoned is terminal: even the authority cannot continue it.
        assert!(intention
            .can_transition(IntentionOp::Continue, "gio")
            .is_err());
    }

    #[test]
    fn uncertainty_names_its_dominant_dimension() {
        let fresh = Uncertainty::default();
        assert!(fresh.is_unassessed());
        assert_eq!(fresh.dominant(), None);
        let assessed = Uncertainty {
            causal: Some(800),
            semantic: Some(200),
            ..Uncertainty::default()
        };
        assert!(!assessed.is_unassessed());
        assert_eq!(assessed.dominant(), Some(("causal", 800)));
    }

    #[test]
    fn impasse_transaction_and_commitment_shapes() {
        assert!(ImpasseReturn::HumanInputRequired.requires_human_input());
        assert!(!ImpasseReturn::Resolved.requires_human_input());
        assert_eq!(ImpasseKind::Distributional.label(), "distributional");

        let mut phase = CognitivePhase::Snapshot;
        let mut count = 1;
        while let Some(next) = phase.next() {
            phase = next;
            count += 1;
        }
        assert_eq!(count, 9);
        assert_eq!(phase, CognitivePhase::Learn);

        let mut tx = CognitiveTransaction {
            parent_transaction: None,
            intention_version: "v3".into(),
            input_world_revision: "rev-9".into(),
            disposition: None,
            learning_delta: String::new(),
        };
        assert!(!tx.is_terminal());
        tx.disposition = Some(TransactionDisposition::Suspend);
        assert!(!tx.is_terminal());
        tx.disposition = Some(TransactionDisposition::Commit);
        assert!(tx.is_terminal());

        assert!(!CommitmentLevel::SharedProposal.enters_world());
        assert!(CommitmentLevel::VerifiedClaim.enters_world());
    }

    #[test]
    fn admission_prices_items_and_allocator_picks_best_performer() {
        let item = ContentItem {
            id: "item-1".into(),
            kind: "hypothesis".into(),
            source: "model".into(),
            expected_utility: 70,
            information_gain: 20,
            urgency: 10,
            attention_cost: 30,
            retrieval_cost: 10,
            maintenance_cost: 5,
        };
        assert_eq!(admission_score(&item), 55);
        assert_eq!(
            admission_class(&item, true, false, false),
            AdmissionClass::Mandatory
        );
        assert_eq!(
            admission_class(&item, false, true, false),
            AdmissionClass::DecisionCritical
        );
        assert_eq!(
            admission_class(&item, false, false, false),
            AdmissionClass::Operational
        );
        let pricey = ContentItem {
            attention_cost: 500,
            ..item.clone()
        };
        assert_eq!(
            admission_class(&pricey, false, false, false),
            AdmissionClass::Background
        );

        let winner = allocate_performer(&[
            (Performer::Model, 80, 30, 10),
            (Performer::Tool, 70, 5, 0),
            (Performer::Human, 90, 60, 5),
        ]);
        // Tool: 70-5-0=65 beats Model 40 and Human 25.
        assert_eq!(winner, Some(Performer::Tool));
        assert_eq!(allocate_performer(&[]), None);
        assert_eq!(portfolio_value(10, 4, 3, 2, 2, 1, 3), 15);
    }

    #[test]
    fn thinking_operator_atlas_and_representation_selection() {
        let atlas = builtin_thinking_operators();
        assert!(atlas.len() >= 12);
        let hunt = atlas
            .iter()
            .find(|op| op.name == "BOUNDARY_HUNT")
            .expect("boundary hunt operator seeded");
        assert_eq!(hunt.group, OperatorGroup::Challenge);
        assert!(hunt.inputs.contains(&"candidate_rule".to_string()));
        assert!(hunt.outputs.contains(&"counterexample".to_string()));

        let reps = representations_for("find callers and test coverage for this change");
        assert!(reps.contains(&RepresentationKind::Graph));
        assert!(reps.contains(&RepresentationKind::Table));
        let fallback = representations_for("ponder something");
        assert_eq!(
            fallback,
            vec![RepresentationKind::Graph, RepresentationKind::Text]
        );
    }

    fn item(id: &str, utility: i64, attention: i64) -> ContentItem {
        ContentItem {
            id: id.into(),
            kind: "hypothesis".into(),
            source: "test".into(),
            expected_utility: utility,
            information_gain: 0,
            urgency: 0,
            attention_cost: attention,
            retrieval_cost: 0,
            maintenance_cost: 0,
        }
    }

    #[test]
    fn broadcast_set_never_drops_mandatory_and_respects_budget() {
        let items = vec![
            item("mand", 0, 50),
            item("good", 100, 10),
            item("pricey", 2000, 1000),
        ];
        let admitted = broadcast_set(&items, &["mand".into()], 100);
        assert_eq!(admitted, vec!["mand", "good"]);
        // Even a budget below the mandatory cost keeps mandatory items.
        let squeezed = broadcast_set(&items, &["mand".into()], 10);
        assert_eq!(squeezed, vec!["mand"]);
    }

    #[test]
    fn semantic_branch_merge_refuses_conflicting_shared_commitments() {
        let a = SemanticBranch {
            id: "a".into(),
            parent: Some("root".into()),
            shared: vec![("goal".into(), "portable".into())],
            divergent: vec![("os".into(), "custom".into())],
        };
        let b = SemanticBranch {
            id: "b".into(),
            parent: Some("root".into()),
            shared: vec![("goal".into(), "portable".into())],
            divergent: vec![("os".into(), "existing".into())],
        };
        let merged = merge_branches(&a, &b).expect("compatible branches merge");
        assert_eq!(merged.id, "a+b");
        assert_eq!(merged.shared.len(), 1);
        assert_eq!(merged.divergent.len(), 2);

        let conflicting = SemanticBranch {
            shared: vec![("goal".into(), "desktop".into())],
            ..b.clone()
        };
        assert!(matches!(
            merge_branches(&a, &conflicting),
            Err(Refusal::BranchConflict { key, .. }) if key == "goal"
        ));
    }

    #[test]
    fn disagreements_escalation_and_level_rules() {
        let claims = vec![
            ("temp".into(), "s1".into(), "20".into()),
            ("temp".into(), "s2".into(), "21".into()),
            ("hum".into(), "s1".into(), "40".into()),
            ("hum".into(), "s2".into(), "40".into()),
        ];
        assert_eq!(disagreements(&claims), vec!["temp"]);

        let assessed = Uncertainty {
            causal: Some(900),
            ..Uncertainty::default()
        };
        assert!(should_escalate(&assessed, 800));
        assert!(!should_escalate(&assessed, 950));
        assert!(!should_escalate(&Uncertainty::default(), 0));

        assert!(level_transition_allowed(
            CommitmentLevel::PrivateThought,
            CommitmentLevel::VerifiedClaim
        ));
        assert!(!level_transition_allowed(
            CommitmentLevel::VerifiedClaim,
            CommitmentLevel::PrivateThought
        ));
    }

    #[test]
    fn curriculum_order_respects_prereqs_and_refuses_cycles() {
        let tasks = vec![
            ("c".into(), 3, vec!["b".into()]),
            ("a".into(), 1, vec![]),
            ("b".into(), 2, vec!["a".into()]),
        ];
        assert_eq!(
            curriculum_order(&tasks).expect("orderable"),
            vec!["a", "b", "c"]
        );
        let cyclic = vec![
            ("a".into(), 1, vec!["b".into()]),
            ("b".into(), 1, vec!["a".into()]),
        ];
        assert!(matches!(
            curriculum_order(&cyclic),
            Err(Refusal::CurriculumCycle { .. })
        ));
        let missing = vec![("a".into(), 1, vec!["ghost".into()])];
        assert!(matches!(
            curriculum_order(&missing),
            Err(Refusal::CurriculumCycle { task, .. }) if task == "a"
        ));
    }

    #[test]
    fn think_benches_are_seeded_with_pass_criteria() {
        let benches = builtin_think_benches();
        assert_eq!(benches.len(), 6);
        assert!(benches.iter().any(|b| b.id == "BENCH-SYNERGY-01"));
        assert!(benches.iter().all(|b| !b.pass.is_empty()));
    }
}
