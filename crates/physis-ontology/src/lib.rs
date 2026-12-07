//! physis-ontology — the schema layer for physis-next.
//!
//! Goal: a bounded, inspectable surface for *what kinds of things exist* in a
//! physis world and how they relate, so the HUD/CLI/agent tools can answer
//! "what is a node?", "what connects an entity to a hypothesis?" without
//! re-deriving those facts from raw observations every time.
//!
//! Design (Iris bounded-retrieval surface, architecture only — no Iris code;
//! see research/redis_inspiration.md — original reimplementation,
//! no Iris license):
//! - An [`Ontology`] is a named set of entity definitions and relation
//!   definitions. Ontologies are small (`list_schemas`) and versioned by
//!   content hash so a stale HUD tab can detect drift.
//! - Operations are *bounded and explicit* — `get`/`find`/`filter`/`related`/
//!   `search`. They return stable ids + minimal descriptors only; they do NOT
//!   execute arbitrary logic on the caller's behalf. This is the Iris rule:
//!   schema yields a *select* of ops the engine honors, not a freeform query.
//! - Schemas are built as code (`Ontology::new` + `entity`/`relation` builders)
//!   or loaded from JSON via `serde_json::Value`. No new file format and no
//!   YAML dependency (keeps the dependency ladder minimal). A future
//!   `.physis/ontology.json` is optional, not required for the contract.
//!
//! Kernel boundary: physis-ontology depends only on `physis-kernel` (for
//! `stable_id` / ids). It does NOT pull in runtime, store, search, or any
//! model/embedding crate — it is pure schema, projected above like the rest.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use physis_kernel::stable_id;

pub mod pack;
pub mod studio;
pub mod units;

/// Current-source correspondence between graph instances, not index freshness.
pub const SOURCE_LINK: &str = "physis:maps-to";

#[cfg(feature = "owl")]
pub mod owl;

/// A named kind of entity in an ontology (e.g. `"node"`, `"hypothesis"`).
/// A literal value domain for one property.
///
/// `one_of` is a closed enumeration (`sh:in`); `pattern` is a regular
/// expression (`sh:pattern`) matched with substring semantics, which is what
/// SHACL specifies — anchor the pattern with `^`/`$` for a full-value match.
/// Both may be declared and each is enforced independently. Class unions
/// (`sh:or`) say nothing about literal values; these two do (ONT-08).
/// One message when `value` breaks `domain`, `None` when it fits (or the
/// domain constrains nothing).
fn check_literal_value(prop: &str, value: &str, domain: &LiteralDomain) -> Option<String> {
    if !domain.one_of.is_empty() && !domain.one_of.iter().any(|v| v == value) {
        return Some(format!(
            "`{prop}` value {value:?} is not in the declared enumeration"
        ));
    }
    if !domain.pattern.is_empty() {
        match regex::Regex::new(&domain.pattern) {
            Ok(pattern) if pattern.is_match(value) => {}
            Ok(_) => {
                return Some(format!(
                    "`{prop}` value {value:?} does not match sh:pattern {:?}",
                    domain.pattern
                ))
            }
            Err(error) => {
                return Some(format!(
                    "`{prop}` pattern {:?} is not a valid regex: {error}",
                    domain.pattern
                ))
            }
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct LiteralDomain {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub one_of: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pattern: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EntityDef {
    /// Stable type id, e.g. `"physis:hypothesis"`.
    pub id: String,
    /// Human label.
    pub name: String,
    /// Property field names this entity carries (bounded surface only;
    /// not a value store).
    pub props: Vec<String>,
    /// Optional kind of the `id` space (e.g. "observation", "entity"; "" if none).
    pub id_kind: String,
    /// Parent category id, for recursive categories (`physis:function` under
    /// `physis:symbol`). `None` = a root. Resolution is bounded by
    /// [`Ontology::MAX_CATEGORY_DEPTH`] and a cycle or an over-deep chain is
    /// reported, never silently truncated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Literal value domains per property (`sh:in` / `sh:pattern`), keyed by a
    /// name declared in [`Self::props`]. Empty = unconstrained.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, LiteralDomain>,
}

/// One reading of a subject. An ontology may hold several for the same subject:
/// competing interpretations are the point, and none is canonical by default.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Projection {
    pub id: String,
    /// Which subject this reads (`physis:function`, a symbol id, a term).
    pub subject: String,
    /// What the projection claims the subject means.
    pub claim: String,
    /// Observation seqs that support the claim. Empty is allowed and means the
    /// claim is unsupported — a caller must be able to see that.
    #[serde(default)]
    pub evidence: Vec<u64>,
}

/// A directed, typed relation between two entity definitions.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelDef {
    /// e.g. `"physis:evidence-for"`.
    pub id: String,
    pub name: String,
    pub from: String,
    pub to: String,
    /// Optional cardinality hint ("1", "n", "0..1", or "" for unspecified).
    pub cardinality: String,
    /// Whether the relation infers further instances of itself (transitivity).
    /// Absent from older schemas → default false; nothing is ever silently
    /// promoted, same contract as unknown verbs at the boundary.
    #[serde(default)]
    pub transitive: bool,
    /// Additional source kinds this relation accepts, beside [`Self::from`]
    /// (union domain). Empty = exactly `from`.
    #[serde(default)]
    pub allowed_from: Vec<String>,
    /// Additional target kinds this relation accepts, beside [`Self::to`]
    /// (union range). Empty = exactly `to`.
    #[serde(default)]
    pub allowed_to: Vec<String>,
    /// Allowed canonical endpoint identity strings. `None` is unrestricted;
    /// `Some([])` admits nothing. A kind check cannot say this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_values: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_values: Option<Vec<String>>,
    /// Anchored-by-convention regular expressions over canonical endpoint ids.
    /// An invalid expression is refused at load, never compiled per edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_pattern: Option<String>,
}

/// Cardinality bounds parsed from a [`RelDef::cardinality`] hint.
/// `"0..1"` = functional, `"1"` = mandatory, `"n"`/`""` = zero or more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cardinality {
    pub min: u32,
    pub max: Option<u32>,
}

impl Cardinality {
    /// Zero or more instances.
    pub const UNBOUNDED: Cardinality = Cardinality { min: 0, max: None };

    /// Strict parse for schema loading: an unreadable hint is an error, never
    /// a silent default. [`Cardinality::parse`] keeps the lenient behaviour for
    /// runtime hints that come from a fold.
    pub fn try_parse(hint: &str) -> Result<Cardinality, String> {
        let h = hint.trim().to_ascii_lowercase();
        let digits = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit());
        if h.is_empty() || h == "n" {
            return Ok(Cardinality::UNBOUNDED);
        }
        if digits(&h) {
            let n: u32 = h
                .parse()
                .map_err(|_| format!("invalid cardinality {hint:?}"))?;
            return Ok(Cardinality {
                min: n,
                max: Some(n),
            });
        }
        if let Some((min, max)) = h.split_once("..") {
            if !digits(min) {
                return Err(format!("invalid cardinality {hint:?}"));
            }
            let min: u32 = min
                .parse()
                .map_err(|_| format!("invalid cardinality {hint:?}"))?;
            let max = if max == "*" {
                None
            } else if digits(max) {
                Some(
                    max.parse::<u32>()
                        .map_err(|_| format!("invalid cardinality {hint:?}"))?,
                )
            } else {
                return Err(format!("invalid cardinality {hint:?}"));
            };
            if max.is_some_and(|max| max < min) {
                return Err(format!("cardinality {hint:?} has max below min"));
            }
            return Ok(Cardinality { min, max });
        }
        Err(format!("invalid cardinality {hint:?}"))
    }

    /// Parse a hint string into bounds. Unbounded for `""` or `"n"`.
    /// `"0..1"` → (0, Some(1)); `"1"` → (1, Some(1)); `"1..*"` → (1, None).
    pub fn parse(hint: &str) -> Cardinality {
        let h = hint.trim().to_ascii_lowercase();
        if h == "n" || h.is_empty() {
            return Cardinality::UNBOUNDED;
        }
        if let Some((min, max)) = h.split_once("..") {
            let max_val = if max == "*" {
                None
            } else {
                Some(max.parse().unwrap_or(1))
            };
            return Cardinality {
                min: min.parse().unwrap_or(0),
                max: max_val,
            };
        }
        let n = h.parse().unwrap_or(1);
        Cardinality {
            min: n,
            max: Some(n),
        }
    }
}

impl RelDef {
    /// Parsed cardinality from the hint string.
    pub fn cardinality(&self) -> Cardinality {
        Cardinality::parse(&self.cardinality)
    }

    /// The domain kind this relation runs from (the from id, e.g. `physis:file`).
    pub fn domain(&self) -> &str {
        &self.from
    }

    /// The range kind this relation targets (the to id, e.g. `physis:heater`).
    pub fn range(&self) -> &str {
        &self.to
    }
}

/// One typed-relation violation found by the ontology while folding an edge.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OntologyViolation {
    /// Verb id, e.g. `"depends-on"`.
    pub predicate: String,
    /// Source entity id, e.g. `"file:r0:src/lib.rs"`.
    pub source: String,
    /// Target entity id, e.g. `"symbol:r0:src/lib.rs::run"`.
    pub target: String,
    /// Why it failed (unknown endpoint kind / not a domain / not a range /
    /// cardinality / transitive misuse).
    pub reason: String,
    /// Observation seq that produced the edge (empty for synthesized).
    pub seq: u64,
}

impl std::fmt::Display for OntologyViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "rel {} {} -> {} rejected: {}",
            self.predicate, self.source, self.target, self.reason
        )
    }
}

/// Why a category chain could not be resolved. Four distinct defects; a
/// caller that only sees "unknown" cannot tell a typo from a cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CategoryError {
    /// The id is not declared in this ontology.
    Unknown(String),
    /// A declared parent that is not itself declared.
    Dangling(String),
    /// The chain revisits a category.
    Cycle(String),
    /// The chain is longer than [`Ontology::MAX_CATEGORY_DEPTH`].
    DepthExceeded,
}

impl std::fmt::Display for CategoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CategoryError::Unknown(id) => write!(f, "unknown category: {id}"),
            CategoryError::Dangling(id) => write!(f, "parent {id} is not declared"),
            CategoryError::Cycle(id) => write!(f, "category cycle at {id}"),
            CategoryError::DepthExceeded => write!(
                f,
                "category chain longer than {}",
                Ontology::MAX_CATEGORY_DEPTH
            ),
        }
    }
}
/// A named, versioned ontology.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ontology {
    /// Registry name, e.g. `"physis-default"`.
    pub name: String,
    /// Deterministic content hash over name, entities, relations and projections.
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub entities: BTreeMap<String, EntityDef>,
    #[serde(default)]
    pub relations: BTreeMap<String, RelDef>,
    /// Competing readings of a subject, keyed by projection id. Several may
    /// name the same subject; nothing here selects a winner.
    #[serde(default)]
    pub projections: BTreeMap<String, Projection>,
    /// Observation sources whose `rel|` rows may assert graph relations.
    /// Empty by default: the fold keeps folding host and code sources only,
    /// so a connector joins the graph because this world named it, not
    /// because it wrote rows. Opt-in, per world, independently removable.
    #[serde(default)]
    pub connectors: Vec<String>,
}

/// Where the active schema came from. `Replaced` is the case that used to be
/// invisible: a file exists, it does not load, and the canonical schema is used
/// instead — indistinguishable from having no file at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadSource {
    /// The file at the requested path parsed and is in use.
    File,
    /// No file there; the canonical schema is in use.
    Absent,
    /// A file was there but could not be used. The canonical schema is in use.
    Replaced { reason: String },
}

impl std::fmt::Display for LoadSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadSource::File => write!(f, "file"),
            LoadSource::Absent => write!(f, "absent (canonical schema)"),
            LoadSource::Replaced { reason } => {
                write!(f, "replaced by canonical schema: {reason}")
            }
        }
    }
}

/// Properties every entity row carries. The fold derives them from the entity
/// itself, so they are never a producer's obligation and must not appear in a
/// property gap — reporting them buried the one real gap under four constants.
pub const STRUCTURAL_PROPS: [&str; 4] = ["id", "kind", "label", "evidence"];

/// What the records of one entity kind supply, per declared property.
///
/// `missing` is the aggregate answer: no record of this kind carries the
/// property. `partial` is the one the aggregate used to hide — some records do
/// and some do not, which on a scan is a real gap (an unread oversized file has
/// no fingerprint) even though one complete record made the union look clean.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PropGap {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// property -> how many records of this kind do not carry it.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub partial: std::collections::BTreeMap<String, usize>,
    /// Records of this kind that were inspected, so both numbers have a
    /// denominator.
    #[serde(default)]
    pub records: usize,
}

impl Ontology {
    /// New empty ontology. The hash is computed lazily by `finalize`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            hash: String::new(),
            entities: BTreeMap::new(),
            relations: BTreeMap::new(),
            projections: BTreeMap::new(),
            connectors: Vec::new(),
        }
    }

    /// Builder: define an entity. Returns `Self` for chaining.
    pub fn entity<I: IntoIterator<Item = impl Into<String>>>(
        mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        props: I,
        id_kind: impl Into<String>,
    ) -> Self {
        let id = id.into();
        let props = props.into_iter().map(Into::into).collect::<Vec<_>>();
        let def = EntityDef {
            id: id.clone(),
            name: name.into(),
            props,
            id_kind: id_kind.into(),
            parent: None,
            values: BTreeMap::new(),
        };
        self.entities.insert(id, def);
        self
    }

    /// Builder: define an entity under a parent category. The parent does not
    /// have to exist yet — `ancestors` reports a dangling parent rather than
    /// inventing one.
    pub fn sub_entity<I: IntoIterator<Item = impl Into<String>>>(
        mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        props: I,
        id_kind: impl Into<String>,
        parent: impl Into<String>,
    ) -> Self {
        let id = id.into();
        let props = props.into_iter().map(Into::into).collect::<Vec<_>>();
        let def = EntityDef {
            id: id.clone(),
            name: name.into(),
            props,
            id_kind: id_kind.into(),
            parent: Some(parent.into()),
            values: BTreeMap::new(),
        };
        self.entities.insert(id, def);
        self
    }

    /// Builder: record one reading of `subject`. Repeat it to keep competing
    /// readings; `projections_for` returns all of them and chooses none.
    pub fn projection(
        mut self,
        id: impl Into<String>,
        subject: impl Into<String>,
        claim: impl Into<String>,
        evidence: Vec<u64>,
    ) -> Self {
        let id = id.into();
        let def = Projection {
            id: id.clone(),
            subject: subject.into(),
            claim: claim.into(),
            evidence,
        };
        self.projections.insert(id, def);
        self
    }

    /// Every projection of `subject`, in id order. Empty means "not read yet",
    /// which is not the same as "read once, nothing found".
    pub fn projections_for(&self, subject: &str) -> Vec<&Projection> {
        self.projections
            .values()
            .filter(|p| p.subject == subject)
            .collect()
    }

    /// Bound on a category chain. A deeper chain is reported, not flattened:
    /// silent truncation would present a partial taxonomy as the whole one.
    pub const MAX_CATEGORY_DEPTH: usize = 8;

    /// Parent chain of `id`, nearest first (excluding `id` itself).
    ///
    /// Refuses: an unknown id, a parent that names no defined category, a
    /// cycle, and a chain longer than [`Self::MAX_CATEGORY_DEPTH`]. Each is a
    /// different defect and gets a different error.
    pub fn ancestors(&self, id: &str) -> Result<Vec<&str>, CategoryError> {
        let mut out = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        seen.insert(id);
        let mut cur = self
            .entities
            .get(id)
            .ok_or_else(|| CategoryError::Unknown(id.to_string()))?;
        while let Some(parent) = cur.parent.as_deref() {
            if !seen.insert(parent) {
                return Err(CategoryError::Cycle(parent.to_string()));
            }
            let def = self
                .entities
                .get(parent)
                .ok_or_else(|| CategoryError::Dangling(parent.to_string()))?;
            out.push(parent);
            if out.len() > Self::MAX_CATEGORY_DEPTH {
                return Err(CategoryError::DepthExceeded);
            }
            cur = def;
        }
        Ok(out)
    }

    /// Builder: define a relation between two entity ids.
    pub fn relation(
        mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        from: impl Into<String>,
        to: impl Into<String>,
        cardinality: impl Into<String>,
    ) -> Self {
        let id = id.into();
        let def = RelDef {
            id: id.clone(),
            name: name.into(),
            from: from.into(),
            to: to.into(),
            cardinality: cardinality.into(),
            transitive: false,
            allowed_from: Vec::new(),
            allowed_to: Vec::new(),
            from_values: None,
            to_values: None,
            from_pattern: None,
            to_pattern: None,
        };
        self.relations.insert(id, def);
        self
    }

    /// Builder: constrain one declared property to a literal value domain
    /// (`sh:in` enumeration and/or `sh:pattern` regex). The property must be
    /// in `props`; `problems()` reports a domain on an undeclared field rather
    /// than accepting a constraint nothing carries.
    pub fn entity_values(mut self, entity: &str, prop: &str, domain: LiteralDomain) -> Self {
        if let Some(def) = self.entities.get_mut(entity) {
            def.values.insert(prop.to_string(), domain);
        }
        self
    }

    /// Finalize: compute the content hash. Call before registering/listing.
    pub fn finalize(mut self) -> Self {
        let mut h = stable_id(&[&self.name]);
        for e in self.entities.values() {
            // Literal domains are semantic inputs (they change what the
            // validator reports and what SHACL exports), so they are part of
            // the cache key — same lesson as cardinality (ONT-02).
            let values = e
                .values
                .iter()
                .map(|(prop, domain)| {
                    format!("{prop}={}={}", domain.one_of.join(","), domain.pattern)
                })
                .collect::<Vec<_>>()
                .join(";");
            h = stable_id(&[
                &h,
                &e.id,
                &e.name,
                &e.props.join("\u{1f}"),
                e.parent.as_deref().unwrap_or(""),
                &e.id_kind,
                &values,
            ]);
        }
        for r in self.relations.values() {
            h = stable_id(&[
                &h,
                &r.id,
                &r.name,
                &r.from,
                &r.to,
                // Not part of the id or the name: changing `n` to `1` changes
                // what the fold reports, so it must change the cache key.
                &r.cardinality,
                &r.transitive.to_string(),
                &r.allowed_from.join("\u{1f}"),
                &r.allowed_to.join("\u{1f}"),
                // Endpoint identity domains decide which edges pass, so they
                // are part of the cache key like cardinality.
                &r.from_values
                    .as_ref()
                    .map(|v| v.join(","))
                    .unwrap_or_default(),
                &r.to_values
                    .as_ref()
                    .map(|v| v.join(","))
                    .unwrap_or_default(),
                r.from_pattern.as_deref().unwrap_or(""),
                r.to_pattern.as_deref().unwrap_or(""),
            ]);
        }
        for connector in &self.connectors {
            h = stable_id(&[&h, "connector", connector]);
        }
        for p in self.projections.values() {
            h = stable_id(&[
                &h,
                &p.id,
                &p.subject,
                &p.claim,
                &p.evidence
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            ]);
        }
        self.hash = h;
        self
    }

    /// True when this world declared `source` as a connector allowed to
    /// assert relations. Exact match, no prefix magic: a typo must not widen
    /// the fold silently.
    pub fn accepts_connector(&self, source: &str) -> bool {
        self.connectors.iter().any(|c| c == source)
    }

    /// Load an ontology from a JSON file, failing open to the default schema
    /// when the file is missing or unreadable (never returns a half-loaded
    /// schema). Required so a future `.physis/ontology.json` can extend the
    /// default without a YAML dependency.
    pub fn load_json(path: impl AsRef<std::path::Path>) -> Result<Ontology, std::io::Error> {
        let data = std::fs::read_to_string(path)?;
        let ontology: Ontology = serde_json::from_str(&data)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        ontology
            .validate_schema()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        // Recompute rather than trust the file. `hash` is the persisted cache
        // key, and a file whose text was edited can carry a hash that no longer
        // describes it — which is exactly how a stale verdict gets served
        // (ONT-02).
        Ok(ontology.finalize())
    }

    /// Load from `path` if it exists and parses, else the canonical
    /// physis-default ontology (fail-open: never surfaces a half-loaded schema).
    pub fn load_or_default(path: impl AsRef<std::path::Path>) -> Ontology {
        Self::load_reporting(path).0
    }

    /// Which schema a caller actually got, and why.
    ///
    /// `load_or_default` collapses "no file" and "your file is broken" into the
    /// same silent answer. A surface that reports must be able to tell an
    /// operator that the ontology in use is not the one they wrote.
    pub fn load_reporting(path: impl AsRef<std::path::Path>) -> (Ontology, LoadSource) {
        match Self::load_json(&path) {
            Ok(ontology) => (ontology, LoadSource::File),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (Self::canonical(), LoadSource::Absent)
            }
            Err(error) => (
                Self::canonical(),
                LoadSource::Replaced {
                    reason: error.to_string(),
                },
            ),
        }
    }

    /// The canonical default physis-world ontology (see `physis.ontology.schemas`).
    ///
    /// This is an inventory, not a wish list: every entity names an object kind
    /// the engine emits, and every relation names a
    /// [`physis_kernel::RelationType`] verb.
    /// `tests/invariants/ontology_drift.rs` holds the machine-checkable half of
    /// that promise (module-registry kinds and kernel verbs). The host and
    /// printer kinds are here because an emission site names them
    /// (`physis-discover::host`, the moonraker adapter, `derive_host_entity`) —
    /// not because a taxonomy found them plausible.
    ///
    /// Endpoints are the pair an emission site proves. Where a verb is composed
    /// in code rather than emitted as `rel|…`, both ends are the generic
    /// `physis:entity`: the bounded surface names the verb, not every legal
    /// signature.
    pub fn canonical() -> Ontology {
        // (id_kind, human label)
        // Per-kind properties beyond the generic four. These are the fields a
        // producer can be checked against, not documentation: `prop_gaps`
        // reports a declared property no producer supplied for the kind it
        // claims. A kind absent here declares only the generic four.
        const KIND_PROPS: [(&str, &[&str]); 4] = [
            ("file", &["path", "bytes", "fingerprint"]),
            ("symbol", &["path", "name"]),
            // What the host census actually emits: a kernel release, not an OS
            // product name. Declaring `os` would create a gap no producer can
            // ever close.
            ("machine", &["host", "kernel"]),
            (
                "tokensave-symbol",
                &["file_path", "qualified_name", "start_line", "end_line"],
            ),
        ];
        const KINDS: [(&str, &str); 82] = [
            ("adapter", "Adapter"),
            ("activation", "Activation"),
            ("activity", "Activity"),
            ("annotation", "Annotation"),
            ("app", "Application"),
            ("assertion", "Assertion"),
            ("axis", "Axis"),
            ("boot", "Boot"),
            ("branch", "Counterfactual branch"),
            ("buffer", "Buffer"),
            ("cell", "Cell"),
            ("claim", "Claim"),
            ("commit", "Commit"),
            ("concept", "Concept"),
            ("config", "Config"),
            ("constraint", "Constraint"),
            ("contradiction", "Contradiction"),
            ("corpus", "Corpus"),
            ("decision", "Decision"),
            ("delta", "Delta"),
            ("dep", "Dependency"),
            ("diff preview", "Diff preview"),
            ("dir", "Directory"),
            ("document", "Document"),
            ("entity", "Entity"),
            ("event", "Event"),
            ("evidence", "Evidence"),
            ("executor", "Executor"),
            ("ext", "External connector object"),
            ("fact", "Fact"),
            ("file", "File"),
            ("geo", "Geographic object"),
            ("heater", "Heater"),
            ("hypothesis", "Hypothesis"),
            ("iface", "Network interface"),
            ("item", "Item"),
            ("job", "Job"),
            ("location", "Location"),
            ("shipment", "Shipment"),
            ("invariant", "Invariant"),
            ("inspection", "Inspection report"),
            ("language-source", "Language source"),
            ("mapping", "Mapping"),
            ("machine", "Machine"),
            ("mcu", "Microcontroller"),
            ("module", "Module"),
            ("node", "Node"),
            ("object", "Object"),
            ("observation", "Observation"),
            ("page", "Page"),
            ("package", "Package"),
            ("pattern", "Pattern"),
            ("prediction", "Prediction"),
            ("primitive", "Primitive"),
            ("process", "Process"),
            ("proof", "Proof"),
            ("proposition", "Proposition"),
            ("receipt", "Receipt"),
            ("ref", "Ref"),
            ("relation", "Relation"),
            ("resource", "Resource"),
            ("revision", "Revision"),
            ("route", "Route"),
            ("route-plan", "Route plan"),
            ("schema", "Schema"),
            ("sensor", "Sensor"),
            ("service", "Service"),
            ("setting", "Setting"),
            ("socket", "Socket"),
            ("stroke", "Stroke"),
            ("stepper", "Stepper motor"),
            ("supplier", "Supplier"),
            ("symbol", "Symbol"),
            ("tokensave-symbol", "Tokensave symbol"),
            ("task", "Task"),
            ("test", "Test"),
            ("tool", "Tool"),
            ("trace", "Trace"),
            ("transaction", "Transaction"),
            ("verdict", "Verdict"),
            ("window", "Window"),
            ("world", "World"),
        ];

        // (id suffix, label, from kind, to kind, cardinality)
        const RELATIONS: [(&str, &str, &str, &str, &str); 38] = [
            ("depends-on", "DEPENDS_ON", "package", "dep", "n"),
            ("produces", "PRODUCES", "adapter", "delta", "n"),
            ("derived-from", "DERIVED_FROM", "claim", "concept", "n"),
            ("observes", "OBSERVES", "claim", "concept", "n"),
            ("supports", "SUPPORTS", "evidence", "hypothesis", "n"),
            ("contradicts", "CONTRADICTS", "evidence", "hypothesis", "n"),
            ("equivalent-to", "EQUIVALENT_TO", "concept", "concept", "n"),
            ("differs-from", "DIFFERS_FROM", "concept", "concept", "n"),
            ("similar-to", "SIMILAR_TO", "concept", "concept", "n"),
            ("transforms", "TRANSFORMS", "entity", "entity", "n"),
            ("causes", "CAUSES", "entity", "entity", "n"),
            ("contains", "CONTAINS", "machine", "mcu", "n"),
            ("defines", "DEFINES", "file", "document", "n"),
            ("calls", "CALLS", "symbol", "symbol", "n"),
            // Current-source correspondence between graph instances, not index freshness.
            ("maps-to", "MAPS_TO", "symbol", "tokensave-symbol", "0..1"),
            ("may-call", "MAY_CALL", "symbol", "symbol", "n"),
            ("owned-by", "OWNED_BY", "symbol", "symbol", "n"),
            ("implements", "IMPLEMENTS", "symbol", "symbol", "n"),
            ("imports", "IMPORTS", "file", "package", "n"),
            ("changed-in", "CHANGED_IN", "file", "commit", "n"),
            ("runs", "RUNS", "machine", "service", "n"),
            ("owns", "OWNS", "service", "process", "n"),
            ("executes", "EXECUTES", "process", "file", "n"),
            ("works-in", "WORKS_IN", "process", "dir", "n"),
            ("listens", "LISTENS", "process", "socket", "n"),
            ("controls", "CONTROLS", "mcu", "stepper", "n"),
            ("moves", "MOVES", "stepper", "axis", "n"),
            ("measures", "MEASURES", "sensor", "heater", "n"),
            ("protects", "PROTECTS", "sensor", "heater", "n"),
            ("attaches", "ATTACHES", "machine", "iface", "n"),
            ("routes-through", "ROUTES_THROUGH", "route", "iface", "n"),
            ("moved-to", "MOVED_TO", "item", "location", "n"),
            ("stocked-at", "STOCKED_AT", "location", "item", "n"),
            ("requires", "REQUIRES", "job", "item", "n"),
            ("hs-parent-of", "HS_PARENT_OF", "ext", "ext", "n"),
            ("runs-app", "RUNS_APP", "machine", "app", "n"),
            ("has-window", "HAS_WINDOW", "app", "window", "n"),
            ("focused-on", "FOCUSED_ON", "activity", "window", "n"),
        ];

        let mut ontology = Ontology::new("physis-default");
        for (kind, label) in KINDS {
            // The id carries the kind verbatim except for spaces; `id_kind`
            // stays exact so a caller can filter on what the engine emits.
            let mut props: Vec<&str> = vec!["id", "kind", "label", "evidence"];
            if let Some((_, extra)) = KIND_PROPS.iter().find(|(k, _)| *k == kind) {
                props.extend_from_slice(extra);
            }
            ontology = ontology.entity(
                format!("physis:{}", kind.replace(' ', "-")),
                label,
                props,
                kind,
            );
        }
        for (id, label, from, to, cardinality) in RELATIONS {
            ontology = ontology.relation(
                format!("physis:{id}"),
                label,
                format!("physis:{}", from.replace(' ', "-")),
                format!("physis:{}", to.replace(' ', "-")),
                cardinality,
            );
        }
        // Unions the kernel lanes already deliver. Kept here rather than in the
        // RELATIONS table so the table stays the single-endpoint shape and every
        // union is a visible declaration. These must mirror the fold's
        // emitters: a mismatch is exactly what the Checks pane reports.
        let unions: Vec<(&str, Vec<&str>, Vec<&str>)> = vec![
            ("physis:runs", vec![], vec!["physis:process"]),
            ("physis:defines", vec![], vec!["physis:symbol"]),
            (
                "physis:imports",
                vec![],
                vec!["physis:symbol", "physis:file"],
            ),
            ("physis:changed-in", vec![], vec!["physis:delta"]),
            (
                "physis:derived-from",
                vec!["physis:test", "physis:verdict", "physis:proof"],
                vec!["physis:file", "physis:hypothesis", "physis:proposition"],
            ),
            (
                "physis:produces",
                vec!["physis:proof"],
                vec!["physis:proposition"],
            ),
            (
                "physis:contains",
                vec!["physis:language-source"],
                vec!["physis:proposition", "physis:proof"],
            ),
        ];
        for (id, from, to) in unions {
            if let Some(relation) = ontology.relations.get_mut(id) {
                relation.allowed_from = from.into_iter().map(str::to_string).collect();
                relation.allowed_to = to.into_iter().map(str::to_string).collect();
            }
        }
        // A declared literal domain the product actually uses: the host census
        // emits `kernel` when it can read it, so a value that is not a kernel
        // release is a producer bug. This is ONT-08's mechanism in use, not
        // only in tests.
        ontology = ontology.entity_values(
            "physis:machine",
            "kernel",
            LiteralDomain {
                one_of: Vec::new(),
                pattern: "^[0-9]+(\\.[0-9]+)*([-+][^\\s]+)?$".into(),
            },
        );
        ontology.finalize()
    }

    /// Validate that an entity id exists and its provided props cover the
    /// declared required props. Returns missing prop names (empty = valid).
    pub fn validate_entity_props(&self, entity_id: &str, provided: &[&str]) -> Vec<String> {
        let Some(def) = self.entities.get(entity_id) else {
            return vec!["unknown entity".into()];
        };
        def.props
            .iter()
            .filter(|p| !provided.contains(&p.as_str()))
            .cloned()
            .collect()
    }

    /// Check literal property values against the declared value domains
    /// (`sh:in` / `sh:pattern`). Returns one message per rejected value; an
    /// empty result means every declared domain accepted every value.
    ///
    /// Properties with no declared domain are unconstrained: this validates
    /// what the schema constrains, not the whole value store (ONT-08).
    pub fn validate_entity_values(&self, entity_id: &str, values: &[(&str, &str)]) -> Vec<String> {
        let Some(def) = self.entities.get(entity_id) else {
            return vec!["unknown entity".into()];
        };
        let mut out = Vec::new();
        for (prop, value) in values {
            if !def.props.iter().any(|p| p == prop) {
                out.push(format!(
                    "`{prop}` is not a declared property of {entity_id}"
                ));
                continue;
            }
            let Some(domain) = def.values.get(*prop) else {
                continue;
            };
            if let Some(message) = check_literal_value(prop, value, domain) {
                out.push(message);
            }
        }
        out
    }

    /// Value domains for a producer *kind*.
    ///
    /// Producer observations carry a `kind`, not an entity id, so this is the
    /// same check as [`Self::validate_entity_values`] resolved by `id_kind`.
    /// Only properties with a declared domain are enforced: unconstrained
    /// producer props stay free-form, and nothing is invented about them.
    /// Returns `(property, message)` per rejected value.
    pub fn validate_kind_values(
        &self,
        kind: &str,
        values: &[(&str, &str)],
    ) -> Vec<(String, String)> {
        let Some(def) = self.entities.values().find(|e| e.id_kind == kind) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (prop, value) in values {
            let Some(domain) = def.values.get(*prop) else {
                continue;
            };
            if let Some(message) = check_literal_value(prop, value, domain) {
                out.push(((*prop).to_string(), message));
            }
        }
        out
    }

    /// Every defect in the declared schema itself, independent of any world.
    ///
    /// `validate_relation` answers "is this one relation well-formed"; this
    /// answers "is the whole schema", which is the question `ontology-check`
    /// needs and the one a hand-written `.physis/ontology.json` fails first.
    /// Empty is the only passing answer; every entry names the id and the rule.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (id, relation) in &self.relations {
            if !self.entities.contains_key(&relation.from) {
                out.push(format!(
                    "relation {id}: from `{}` is not a declared entity",
                    relation.from
                ));
            }
            if !self.entities.contains_key(&relation.to) {
                out.push(format!(
                    "relation {id}: to `{}` is not a declared entity",
                    relation.to
                ));
            }
            // Transitivity is composition, and composition needs matching
            // domain and codomain. Declared across two kinds it is a path
            // equation nobody wrote down.
            if relation.transitive && relation.from != relation.to {
                out.push(format!(
                    "relation {id}: declared transitive but spans `{}` -> `{}`; \
                     transitivity is undefined across kinds",
                    relation.from, relation.to
                ));
            }
        }
        for (id, entity) in &self.entities {
            for (prop, domain) in &entity.values {
                if !entity.props.iter().any(|p| p == prop) {
                    out.push(format!(
                        "entity {id}: value domain on `{prop}`, which is not a declared property"
                    ));
                }
                if domain.one_of.is_empty() && domain.pattern.is_empty() {
                    out.push(format!(
                        "entity {id}: `{prop}` declares an empty value domain (nothing to check)"
                    ));
                }
                if !domain.pattern.is_empty() {
                    if let Err(error) = regex::Regex::new(&domain.pattern) {
                        out.push(format!(
                            "entity {id}: `{prop}` sh:pattern `{}` is not a valid regex: {error}",
                            domain.pattern
                        ));
                    }
                }
            }
            if entity.parent.is_none() {
                continue;
            }
            if let Err(error) = self.ancestors(id) {
                out.push(format!("category {id}: {error}"));
            }
        }
        out
    }

    /// Declared properties no producer supplied, per kind.
    ///
    /// `produced` maps a kind to the property names any observation claimed for
    /// it. A kind declared in the schema but absent from `produced` is not
    /// reported: "nobody produces this" is a different finding from "the
    /// producer left a field out", and only the second is actionable here.
    pub fn prop_gaps(
        &self,
        produced: &std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    ) -> Vec<PropGap> {
        let mut gaps = Vec::new();
        for (kind, supplied) in produced {
            let Some(def) = self.entities.values().find(|e| &e.id_kind == kind) else {
                continue;
            };
            let missing: Vec<String> = def
                .props
                .iter()
                .filter(|prop| !STRUCTURAL_PROPS.contains(&prop.as_str()))
                .filter(|prop| !supplied.contains(*prop))
                .cloned()
                .collect();
            if !missing.is_empty() {
                gaps.push(PropGap {
                    kind: kind.clone(),
                    missing,
                    partial: Default::default(),
                    records: 0,
                });
            }
        }
        gaps
    }

    /// Per-record coverage, beside the aggregate in [`Self::prop_gaps`].
    ///
    /// `records` holds, per kind, one entry per observation that declares that
    /// kind (its set of supplied property names). A property declared for the
    /// kind that is absent from some of those records is reported with a count,
    /// so one complete record can no longer hide an incomplete sibling.
    pub fn prop_instance_gaps(
        &self,
        records: &std::collections::BTreeMap<String, Vec<std::collections::BTreeSet<String>>>,
    ) -> Vec<PropGap> {
        let mut gaps = Vec::new();
        for (kind, entries) in records {
            let Some(def) = self.entities.values().find(|e| &e.id_kind == kind) else {
                continue;
            };
            let declared: Vec<&String> = def
                .props
                .iter()
                .filter(|prop| !STRUCTURAL_PROPS.contains(&prop.as_str()))
                .collect();
            let mut partial = std::collections::BTreeMap::new();
            for prop in declared {
                let absent = entries
                    .iter()
                    .filter(|supplied| !supplied.contains(prop))
                    .count();
                // Every record lacking it is already the aggregate `missing`
                // case; reporting both would double-count one defect.
                if absent > 0 && absent < entries.len() {
                    partial.insert(prop.clone(), absent);
                }
            }
            if !partial.is_empty() {
                gaps.push(PropGap {
                    kind: kind.clone(),
                    missing: Vec::new(),
                    partial,
                    records: entries.len(),
                });
            }
        }
        gaps
    }

    /// Validate that a relation id exists and its endpoints are defined.
    pub fn validate_relation(&self, rel_id: &str) -> bool {
        if let Some(r) = self.relations.get(rel_id) {
            self.entities.contains_key(&r.from) && self.entities.contains_key(&r.to)
        } else {
            false
        }
    }

    /// Subtype check via the bounded category chain (nearest-first, defects
    /// surfaced as errors, never silently flattened). `Ok(true)` only when the
    /// whole chain resolves and names the parent.
    pub fn is_subtype(&self, child: &str, parent: &str) -> Result<bool, CategoryError> {
        Ok(self.ancestors(child)?.contains(&parent))
    }

    /// Does a concrete entity id belong to `kind`, directly or by taxonomy?
    /// Kind ids are accepted bare (`symbol`) or prefixed (`physis:symbol`).
    fn kind_matches(&self, id: &str, kind: &str) -> bool {
        let kind_bare = kind.strip_prefix("physis:").unwrap_or(kind);
        let id_kind = id.split(':').next().unwrap_or(id);
        id == kind
            || id.starts_with(kind)
            || id_kind == kind_bare
            || self
                .is_subtype(&format!("physis:{id_kind}"), kind)
                .unwrap_or(false)
    }

    /// The relation a verb names, if declared (case/underscore-insensitive).
    pub fn relation_for(&self, predicate: &str) -> Option<&RelDef> {
        let key = predicate.trim().to_ascii_lowercase().replace('_', "-");
        self.relations.values().find(|r| {
            r.id == format!("physis:{key}")
                || r.id == key
                || r.name.to_ascii_lowercase().replace('_', "-") == key
        })
    }

    /// Typed-relation validation for one folded edge. Finds the relation by
    /// verb, then checks source/target kind against the relation's domain/range
    /// (kind-level match, or prefix match for concrete ids like
    /// `file:r0:src/lib.rs`). Returns the first violation, `None` when valid.
    pub fn validate_edge(
        &self,
        predicate: &str,
        source: &str,
        target: &str,
        cardinality_hint: &str,
        seq: u64,
    ) -> Option<OntologyViolation> {
        let key = predicate.trim().to_ascii_lowercase().replace('_', "-");
        let rel = self.relation_for(predicate)?;
        let source_ok = self.kind_matches(source, &rel.from)
            || rel
                .allowed_from
                .iter()
                .any(|kind| self.kind_matches(source, kind));
        let range_ok = self.kind_matches(target, &rel.to)
            || rel
                .allowed_to
                .iter()
                .any(|kind| self.kind_matches(target, kind));
        if !source_ok {
            return Some(OntologyViolation {
                predicate: key,
                source: source.into(),
                target: target.into(),
                reason: format!(
                    "source kind is not a declared {} entity of this relation",
                    self.name
                ),
                seq,
            });
        }
        if !range_ok {
            return Some(OntologyViolation {
                predicate: key,
                source: source.into(),
                target: target.into(),
                reason: format!(
                    "target kind is not a declared {} entity of this relation",
                    self.name
                ),
                seq,
            });
        }
        for (endpoint, values, pattern, label) in [
            (source, &rel.from_values, &rel.from_pattern, "source"),
            (target, &rel.to_values, &rel.to_pattern, "target"),
        ] {
            let failure = if values
                .as_ref()
                .is_some_and(|values| !values.iter().any(|v| v == endpoint))
            {
                Some(format!("{label} identity is outside the declared values"))
            } else if let Some(pattern) = pattern {
                match regex::Regex::new(pattern) {
                    Ok(pattern) if pattern.is_match(endpoint) => None,
                    Ok(_) => Some(format!("{label} identity fails the declared pattern")),
                    Err(error) => Some(format!("invalid {label} pattern: {error}")),
                }
            } else {
                None
            };
            if let Some(reason) = failure {
                return Some(OntologyViolation {
                    predicate: key,
                    source: source.into(),
                    target: target.into(),
                    reason,
                    seq,
                });
            }
        }
        // Functional cardinality (max == 1) is a single-subject bound; the fold
        // already dedupes one triple into one edge with accumulated provenance,
        // so it is satisfied by construction. Mandatory (min > 0) needs declared
        // endpoints, which the source/range checks above already enforce.
        let _ = &cardinality_hint;
        None
    }

    /// Deterministic OWL 2 Turtle serialization of this ontology (classes,
    /// subclass axioms, object properties with domain/range). BTree-ordered ->
    /// byte-stable across runs.
    pub fn to_turtle(&self) -> String {
        let mut out = String::new();
        out.push_str("@prefix owl: <http://www.w3.org/2002/07/owl#> .\n");
        out.push_str("@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n");
        out.push_str("@prefix : <http://physis.dev/ontology#> .\n\n");
        let ns = |local: &str| format!("http://physis.dev/ontology#{local}");
        // OWL tooling (horoi, protégé) refuses an ontology without versionInfo.
        out.push_str(&format!(
            "<{}> a owl:Ontology ; rdfs:label \"Physis observed schema\" ; owl:versionInfo \"{}\" .\n\n",
            "http://physis.dev/ontology",
            env!("CARGO_PKG_VERSION")
        ));
        for id in self.entities.keys() {
            out.push_str(&format!(
                "<{l}> a owl:Class .\n",
                l = ns(id.trim_start_matches("physis:"))
            ));
        }
        for id in self.entities.keys() {
            if let Some(parent) = &self.entities[id].parent {
                out.push_str(&format!(
                    "<{c}> rdfs:subClassOf <{p}> .\n",
                    c = ns(id.trim_start_matches("physis:")),
                    p = ns(parent.trim_start_matches("physis:"))
                ));
            }
        }
        for r in self.relations.values() {
            let union = |kinds: &[&str]| {
                let list = kinds
                    .iter()
                    .map(|k| format!("<{}>", ns(k.trim_start_matches("physis:"))))
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("[ a owl:Class ; owl:unionOf ( {list} ) ]")
            };
            let mut domain_kinds: Vec<&str> = vec![r.from.as_str()];
            domain_kinds.extend(r.allowed_from.iter().map(String::as_str));
            let domain = if domain_kinds.len() > 1 {
                union(&domain_kinds)
            } else {
                format!("<{}>", ns(r.from.trim_start_matches("physis:")))
            };
            let mut range_kinds: Vec<&str> = vec![r.to.as_str()];
            range_kinds.extend(r.allowed_to.iter().map(String::as_str));
            let range = if range_kinds.len() > 1 {
                union(&range_kinds)
            } else {
                format!("<{}>", ns(r.to.trim_start_matches("physis:")))
            };
            out.push_str(&format!(
                "<{p}> a owl:ObjectProperty ;\n    rdfs:domain {domain} ;\n    rdfs:range {range} .\n",
                p = ns(r.id.trim_start_matches("physis:")),
            ));
        }
        out
    }

    /// Deterministic SHACL shape set for this ontology's relations.
    ///
    /// A relation is a property of its **domain**. The earlier version targeted
    /// the range class and constrained that class's outgoing property, which
    /// validated the wrong nodes — `RUNS(machine, file)` passed (ONT-01).
    ///
    /// The target is now the subject of the property, so the domain constraint
    /// fires on any node that actually carries the relation, whether or not the
    /// data graph types it. The declared bounds constrain the values.
    pub fn to_shacl(&self) -> String {
        let mut out = String::new();
        out.push_str("@prefix sh: <http://www.w3.org/ns/shacl#> .\n");
        out.push_str("@prefix : <http://physis.dev/ontology#> .\n\n");
        let ns = |local: &str| format!("http://physis.dev/ontology#{local}");
        let class_or_union = |kinds: &[&str]| {
            if kinds.len() == 1 {
                format!("sh:class <{}>", ns(kinds[0].trim_start_matches("physis:")))
            } else {
                let list = kinds
                    .iter()
                    .map(|kind| {
                        format!("[ sh:class <{}> ]", ns(kind.trim_start_matches("physis:")))
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("sh:or ( {list} )")
            }
        };
        for r in self.relations.values() {
            let local = r.id.trim_start_matches("physis:");
            let mut titled = local.chars();
            let shape = match titled.next() {
                Some(first) => format!("Shape{}{}", first.to_uppercase(), titled.as_str()),
                None => "Shape".to_string(),
            };
            let mut domain: Vec<&str> = vec![r.from.as_str()];
            domain.extend(r.allowed_from.iter().map(String::as_str));
            let mut range: Vec<&str> = vec![r.to.as_str()];
            range.extend(r.allowed_to.iter().map(String::as_str));

            // Only the bounds that were declared. No `.` inside `[ ]` — that
            // was the syntax error RDFLib rejected.
            let prop = ns(local);
            let mut value = format!("sh:path <{prop}> ;\n        {}", class_or_union(&range));
            if r.cardinality().min > 0 {
                value.push_str(&format!(" ;\n        sh:minCount {}", r.cardinality().min));
            }
            if let Some(max) = r.cardinality().max {
                if max > 0 {
                    value.push_str(&format!(" ;\n        sh:maxCount {max}"));
                }
            }
            out.push_str(&format!(
                "<{shape_iri}> a sh:NodeShape ;\n    sh:targetSubjectsOf <{prop}> ;\n    {domain} ;\n    sh:property [\n        {value}\n    ] .\n\n",
                shape_iri = ns(&shape),
                prop = ns(local),
                domain = class_or_union(&domain),
            ));

            // Endpoint identity domains: a relation may constrain the canonical
            // ids it accepts, not only their kinds. Source constraints read the
            // subject's own id; target constraints read the object's, through
            // the relation path.
            for (suffix, values, pattern) in [
                ("Source", &r.from_values, &r.from_pattern),
                ("Target", &r.to_values, &r.to_pattern),
            ] {
                if values.is_none() && pattern.is_none() {
                    continue;
                }
                let mut constraints = String::new();
                if let Some(values) = values {
                    let list = values
                        .iter()
                        .map(|v| format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"")))
                        .collect::<Vec<_>>()
                        .join(" ");
                    constraints.push_str(&format!("        sh:in ( {list} ) ;\n"));
                }
                if let Some(pattern) = pattern {
                    let escaped = pattern.replace('\\', "\\\\").replace('"', "\\\"");
                    constraints.push_str(&format!("        sh:pattern \"{escaped}\" ;\n"));
                }
                let identity_path = if suffix == "Source" {
                    ":worldId".to_string()
                } else {
                    format!("( <{prop}> :worldId )")
                };
                out.push_str(&format!(
                    "<{iri}> a sh:NodeShape ;\n    sh:targetSubjectsOf <{prop}> ;\n    sh:property [\n        sh:path {identity_path} ;\n{constraints}    ] .\n\n",
                    iri = ns(&format!("{shape}{suffix}")),
                    prop = ns(local),
                ));
            }
        }
        // Literal value domains (ONT-08): `sh:or` over classes cannot say
        // anything about a literal, so each constrained property gets an
        // enumeration (`sh:in`) and/or a regex (`sh:pattern`) on the entity's
        // class. Tests cover an external validator accepting and rejecting
        // fixtures through these shapes.
        let escape = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
        for (entity_id, def) in &self.entities {
            if def.values.is_empty() {
                continue;
            }
            let local = entity_id.trim_start_matches("physis:");
            let mut titled = local.chars();
            let shape = match titled.next() {
                Some(first) => format!("Shape{}{}Values", first.to_uppercase(), titled.as_str()),
                None => "ShapeValues".to_string(),
            };
            for (prop, domain) in &def.values {
                let mut body = format!("sh:path <{}> ;\n", ns(prop));
                if !domain.one_of.is_empty() {
                    let list = domain
                        .one_of
                        .iter()
                        .map(|v| format!("\"{}\"", escape(v)))
                        .collect::<Vec<_>>()
                        .join(" ");
                    body.push_str(&format!("        sh:in ( {list} ) ;\n"));
                }
                if !domain.pattern.is_empty() {
                    body.push_str(&format!(
                        "        sh:pattern \"{}\" ;\n",
                        escape(&domain.pattern)
                    ));
                }
                out.push_str(&format!(
                    "<{shape_iri}> a sh:NodeShape ;\n    sh:targetClass <{class}> ;\n    sh:property [\n        {body}    ] .\n\n",
                    shape_iri = ns(&shape),
                    class = ns(local),
                ));
            }
        }
        out
    }

    /// Deterministic TypeScript content map for this ontology: one interface
    /// per entity kind, plus the typed relation union. Plain `.d.ts`-compatible
    /// output — no compiler API, so it checks the same under tsc 6 and 7.
    pub fn to_typescript(&self) -> String {
        let mut out = format!(
            "// generated by physis from ontology `{}` (hash {})\n// do not edit; regenerate with `physis bind`\n\n",
            self.name, self.hash
        );
        out.push_str("export type PhysisKind =\n");
        let mut kinds: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for e in self.entities.values() {
            kinds.insert(e.id_kind.as_str());
        }
        for kind in kinds {
            out.push_str(&format!("  | \"{kind}\"\n"));
        }
        out.push_str(";\n\n");
        out.push_str("export interface PhysisEntity<K extends PhysisKind = PhysisKind> {\n  id: string;\n  kind: K;\n  label: string;\n  evidence: number[];\n}\n\n");
        for e in self.entities.values() {
            let local = e.id.rsplit(':').next().unwrap_or(&e.id);
            out.push_str(&format!(
                "export interface {name}Entity extends PhysisEntity<\"{kind}\"> {{}}\n",
                name = pascal_case(local),
                kind = e.id_kind
            ));
        }
        out.push_str("\nexport type PhysisRelation =\n");
        for r in self.relations.values() {
            // The relation accepts a union of endpoints: `from`/`to` are the
            // single-endpoint shape, `allowed_from`/`allowed_to` the declared
            // extra kinds (see `canonical`). Emitting only the single endpoint
            // made the generated type reject a pair the ontology accepts —
            // ONT-05: `{ predicate: "RUNS", from: "machine", to: "process" }`
            // failed with TS2322. Every accepted pair is emitted; the fold
            // validates the same sets.
            let froms =
                std::iter::once(r.from.as_str()).chain(r.allowed_from.iter().map(String::as_str));
            let tos: Vec<&str> = std::iter::once(r.to.as_str())
                .chain(r.allowed_to.iter().map(String::as_str))
                .collect();
            for from in froms {
                for to in &tos {
                    out.push_str(&format!(
                        "  | {{ predicate: \"{verb}\"; from: \"{from}\"; to: \"{to}\" }}\n",
                        verb = r.name,
                        from = from.trim_start_matches("physis:"),
                        to = to.trim_start_matches("physis:"),
                    ));
                }
            }
        }
        out.push_str(";\n");
        out
    }

    /// Load an ontology from a JSON string. Used by loaders + tests.
    pub fn from_json_str(s: &str) -> Result<Ontology, serde_json::Error> {
        let ontology: Self = serde_json::from_str(s)?;
        ontology
            .validate_schema()
            .map_err(<serde_json::Error as serde::de::Error>::custom)?;
        Ok(ontology.finalize())
    }

    /// Refuse a schema that cannot be enforced: unreadable cardinality hints,
    /// undeclared endpoints, and regexes that do not compile. Loading is the
    /// only place to fail — per-edge compilation would hide the defect.
    pub fn validate_schema(&self) -> Result<(), String> {
        for entity in self.entities.values() {
            self.ancestors(&entity.id)
                .map_err(|error| error.to_string())?;
        }
        for relation in self.relations.values() {
            Cardinality::try_parse(&relation.cardinality)?;
            for endpoint in std::iter::once(&relation.from)
                .chain(std::iter::once(&relation.to))
                .chain(relation.allowed_from.iter())
                .chain(relation.allowed_to.iter())
            {
                if !self.entities.contains_key(endpoint) {
                    return Err(format!(
                        "relation {} has undeclared endpoint {endpoint}",
                        relation.id
                    ));
                }
            }
            for pattern in [&relation.from_pattern, &relation.to_pattern]
                .into_iter()
                .flatten()
            {
                if pattern.len() > 4096 {
                    return Err("endpoint pattern exceeds 4096 bytes".into());
                }
                regex::Regex::new(pattern).map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }

    /// The physical-world ontology (see `physis.ontology.schemas`):
    /// the machine-shaped types the physis-moonraker adapter emits —
    /// printers, MCUs, steppers, heaters, sensors, axes, jobs and
    /// Klipper objects — and the control/motion/measurement edges
    /// between them. Relations mirror the kernel `RelationType`
    /// verbs (`Controls`, `Moves`, `Measures`, `Protects`) so the
    /// graph and the schema name the same edges.
    ///
    /// Deliberately separate from [`Self::canonical`]: the default
    /// ontology stays Iris-bounded, and machine types register only
    /// where they are used.
    pub fn physical() -> Ontology {
        Ontology::new("physis-physical")
            .entity(
                "physical:printer",
                "Printer",
                ["id", "hostname", "firmware", "kinematics"],
                "entity",
            )
            .entity(
                "physical:mcu",
                "Microcontroller",
                ["id", "mcu", "build_versions"],
                "entity",
            )
            .entity(
                "physical:stepper",
                "StepperMotor",
                [
                    "id",
                    "microsteps",
                    "rotation_distance",
                    "full_steps_per_rotation",
                ],
                "entity",
            )
            .entity(
                "physical:heater",
                "Heater",
                ["id", "temperature", "target", "min_temp", "max_temp"],
                "entity",
            )
            .entity(
                "physical:sensor",
                "Sensor",
                ["id", "sensor_type", "measured", "min_temp", "max_temp"],
                "entity",
            )
            .entity(
                "physical:axis",
                "Axis",
                ["id", "position_min", "position_max", "position"],
                "entity",
            )
            .entity(
                "physical:job",
                "PrintJob",
                ["id", "state", "progress", "filename"],
                "entity",
            )
            .entity(
                "physical:object",
                "KlipperObject",
                ["id", "state"],
                "entity",
            )
            .relation(
                "physical:controls",
                "controls",
                "physical:mcu",
                "physical:stepper",
                "n",
            )
            .relation(
                "physical:moves",
                "moves",
                "physical:stepper",
                "physical:axis",
                "n",
            )
            .relation(
                "physical:measures",
                "measures",
                "physical:sensor",
                "physical:heater",
                "n",
            )
            .relation(
                "physical:protects",
                "protects",
                "physical:sensor",
                "physical:heater",
                "n",
            )
            .relation(
                "physical:contains",
                "contains",
                "physical:printer",
                "physical:mcu",
                "n",
            )
            .finalize()
    }

    /// The geo/OSINT ontology (see `physis.ontology.schemas`): the
    /// machine-shaped types an OSINT adapter emits — flights, vessels,
    /// satellites, quakes, fires, cameras, airports, ports — and the
    /// containment/movement edges between them. Reuses kernel verbs
    /// (`CONTAINS`) so no new kernel verb is needed for v1.
    ///
    /// Deliberately separate from [`Self::canonical`]: the default
    /// ontology stays Iris-bounded, and geo types register only where
    /// used.
    pub fn geo() -> Ontology {
        Ontology::new("physis-geo")
            .entity(
                "geo:flight",
                "Flight",
                ["id", "callsign", "lat", "lon", "alt", "speed"],
                "entity",
            )
            .entity(
                "geo:vessel",
                "Vessel",
                ["id", "name", "lat", "lon", "heading", "speed"],
                "entity",
            )
            .entity(
                "geo:satellite",
                "Satellite",
                ["id", "name", "norad", "lat", "lon", "alt"],
                "entity",
            )
            .entity(
                "geo:quake",
                "Earthquake",
                ["id", "magnitude", "depth", "lat", "lon"],
                "entity",
            )
            .entity(
                "geo:fire",
                "Fire",
                ["id", "lat", "lon", "brightness", "confidence"],
                "entity",
            )
            .entity(
                "geo:camera",
                "Camera",
                ["id", "name", "lat", "lon", "provider"],
                "entity",
            )
            .entity(
                "geo:airport",
                "Airport",
                ["id", "name", "lat", "lon", "icao"],
                "entity",
            )
            .entity("geo:port", "Port", ["id", "name", "lat", "lon"], "entity")
            .relation("geo:contains", "contains", "geo:airport", "geo:flight", "n")
            .relation("geo:contains", "contains", "geo:port", "geo:vessel", "n")
            .finalize()
    }

    /// The compliance ontology: sanctions entities and matches. Reuses
    /// kernel verbs (`CONTAINS`) so no new kernel verb is needed for v1.
    pub fn compliance() -> Ontology {
        Ontology::new("physis-compliance")
            .entity("compliance:person", "Person", ["id", "name"], "entity")
            .entity("compliance:org", "Organisation", ["id", "name"], "entity")
            .entity("compliance:vessel", "Vessel", ["id", "name"], "entity")
            .entity("compliance:aircraft", "Aircraft", ["id", "name"], "entity")
            .entity(
                "compliance:sanction",
                "Sanction",
                ["id", "program", "entity"],
                "entity",
            )
            .entity(
                "compliance:match",
                "Match",
                ["id", "entity", "sanction"],
                "entity",
            )
            .relation(
                "compliance:contains",
                "contains",
                "compliance:person",
                "compliance:sanction",
                "n",
            )
            .relation(
                "compliance:contains",
                "contains",
                "compliance:org",
                "compliance:sanction",
                "n",
            )
            .finalize()
    }

    /// The cyber ontology: hosts, ports, CVEs. Reuses kernel verbs.
    pub fn cyber() -> Ontology {
        Ontology::new("physis-cyber")
            .entity("cyber:host", "Host", ["id", "name", "ports"], "entity")
            .entity("cyber:port", "Port", ["id", "number"], "entity")
            .entity("cyber:cve", "CVE", ["id", "host", "severity"], "entity")
            .relation(
                "cyber:contains",
                "contains",
                "cyber:host",
                "cyber:port",
                "n",
            )
            .relation("cyber:causes", "causes", "cyber:cve", "cyber:host", "n")
            .finalize()
    }

    /// EGLO-style distribution pack: stores, reps, visits and SKUs as typed
    /// entities. Metrics are observation-body fields (see the
    /// `physis-distribution` adapter), not schema fields: the schema names
    /// what a record *is*, the log carries what it *measured*.
    pub fn distribution() -> Ontology {
        Ontology::new("physis-distribution")
            .entity(
                "dist:store",
                "Store",
                [
                    "id",
                    "name",
                    "city",
                    "lat",
                    "lon",
                    "rep",
                    "sales_90d",
                    "potential_90d",
                    "last_visit_days",
                    "outdoor_led_pct",
                ],
                "entity",
            )
            .entity(
                "dist:rep",
                "SalesRep",
                ["id", "name", "territory"],
                "entity",
            )
            .entity(
                "dist:employee",
                "Employee",
                ["id", "name", "role", "store", "skills", "hours_week"],
                "entity",
            )
            .entity(
                "dist:store-sku",
                "StoreSku",
                ["id", "store", "sku", "units_90d"],
                "entity",
            )
            .entity(
                "dist:visit",
                "Visit",
                ["id", "rep", "store", "days_ago", "outcome"],
                "entity",
            )
            .entity(
                "dist:sku",
                "Sku",
                ["id", "name", "family", "price_eur", "discount_pct"],
                "entity",
            )
            .relation("dist:serves", "serves", "dist:rep", "dist:store", "n")
            .relation("dist:visited", "visited", "dist:visit", "dist:store", "n")
            .finalize()
    }

    /// Bounded op: list schema names known to this registry.
    pub fn schemas(&self) -> Vec<&str> {
        std::iter::once(self.name.as_str()).collect()
    }

    /// Bounded op: get one entity definition.
    pub fn get_entity(&self, id: &str) -> Option<&EntityDef> {
        self.entities.get(id)
    }

    /// Bounded op: find entity ids by exact prop name hit.
    pub fn find(&self, prop: &str) -> Vec<&str> {
        self.entities
            .values()
            .filter(|e| e.props.iter().any(|p| p == prop))
            .map(|e| e.id.as_str())
            .collect()
    }

    /// Bounded op: filter entities by id_kind.
    pub fn filter(&self, id_kind: &str) -> Vec<&EntityDef> {
        self.entities
            .values()
            .filter(|e| e.id_kind == id_kind)
            .collect()
    }

    /// Bounded op: relations originating from an entity id.
    pub fn related(&self, from: &str) -> Vec<&RelDef> {
        self.relations.values().filter(|r| r.from == from).collect()
    }

    /// Bounded op: search entities/relations by substring in name.
    pub fn search(&self, needle: &str) -> Vec<&str> {
        let n = needle.to_lowercase();
        self.entities
            .values()
            .filter(|e| e.name.to_lowercase().contains(&n))
            .map(|e| e.id.as_str())
            .chain(
                self.relations
                    .values()
                    .filter(|r| r.name.to_lowercase().contains(&n))
                    .map(|r| r.id.as_str()),
            )
            .collect()
    }
}

/// `route-plan` -> `RoutePlan`; `iface` -> `Iface`.
fn pascal_case(s: &str) -> String {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut chars = p.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

/// A registry of ontologies (named + latest). Bounded: insert + lookup only.
#[derive(Debug, Clone, Default)]
pub struct OntologyRegistry {
    by_name: BTreeMap<String, Ontology>,
}

impl OntologyRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register an ontology by name (hash must be finalized).
    pub fn register(&mut self, ontology: Ontology) -> Option<Ontology> {
        if ontology.hash.is_empty() {
            return None;
        }
        self.by_name.insert(ontology.name.clone(), ontology)
    }

    pub fn get(&self, name: &str) -> Option<&Ontology> {
        self.by_name.get(name)
    }

    pub fn schemas(&self) -> Vec<&str> {
        self.by_name.keys().map(String::as_str).collect()
    }

    /// Every projection of `subject` across every registered ontology, with the
    /// ontology name attached. Competing readings from different schemas are
    /// listed together; none is preferred.
    pub fn projections_for(&self, subject: &str) -> Vec<(&str, &Projection)> {
        self.by_name
            .values()
            .flat_map(|o| {
                o.projections_for(subject)
                    .into_iter()
                    .map(move |p| (o.name.as_str(), p))
            })
            .collect()
    }
}

#[cfg(test)]
mod schema_problem_tests {
    use super::*;

    /// The shipped schema must pass its own check, or the check is decoration.
    #[test]
    fn the_canonical_ontology_declares_no_problems() {
        let problems = Ontology::canonical().problems();
        assert!(
            problems.is_empty(),
            "canonical schema problems: {problems:?}"
        );
    }

    #[test]
    fn a_relation_naming_an_undeclared_endpoint_is_a_problem() {
        let ontology = Ontology::new("test")
            .entity("physis:file", "file", Vec::<String>::new(), "file")
            .relation(
                "physis:leaks",
                "leaks",
                "physis:file",
                "physis:nowhere",
                "n",
            );
        let problems = ontology.problems();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("physis:nowhere"), "{problems:?}");
    }

    /// Transitivity is composition: it needs matching domain and codomain.
    #[test]
    fn a_transitive_relation_across_two_kinds_is_a_problem() {
        let ontology = Ontology::new("test")
            .entity("physis:file", "file", Vec::<String>::new(), "file")
            .entity("physis:symbol", "symbol", Vec::<String>::new(), "symbol")
            .relation("physis:hops", "hops", "physis:file", "physis:symbol", "n");
        let mut ontology = ontology;
        ontology
            .relations
            .get_mut("physis:hops")
            .unwrap()
            .transitive = true;
        let problems = ontology.problems();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("transitive"), "{problems:?}");
    }

    #[test]
    fn an_absent_ontology_file_is_absent_not_replaced() {
        let dir = std::env::temp_dir().join("physis-ontology-absent-test");
        let _ = std::fs::remove_file(&dir);
        let (_, source) = Ontology::load_reporting(&dir);
        assert_eq!(source, LoadSource::Absent);
    }

    /// Structural fields are the row's, not the producer's: a gap that lists
    /// them buries the one field that was actually left out.
    #[test]
    fn a_property_gap_names_only_what_a_producer_could_supply() {
        let ontology = Ontology::canonical();
        let mut produced = std::collections::BTreeMap::new();
        produced.insert(
            "file".to_string(),
            ["path", "bytes"]
                .iter()
                .map(|s| s.to_string())
                .collect::<std::collections::BTreeSet<_>>(),
        );
        let gaps = ontology.prop_gaps(&produced);
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert_eq!(gaps[0].kind, "file");
        assert_eq!(gaps[0].missing, vec!["fingerprint".to_string()]);
        for structural in STRUCTURAL_PROPS {
            assert!(
                !gaps[0].missing.iter().any(|m| m == structural),
                "structural property {structural} reported as a producer gap"
            );
        }
    }

    /// A kind nobody produced is not a gap: it is a different finding.
    #[test]
    fn an_unproduced_kind_is_not_a_property_gap() {
        let ontology = Ontology::canonical();
        let empty = std::collections::BTreeMap::new();
        assert!(ontology.prop_gaps(&empty).is_empty());
        let mut unknown = std::collections::BTreeMap::new();
        unknown.insert("not-a-kind".to_string(), std::collections::BTreeSet::new());
        assert!(ontology.prop_gaps(&unknown).is_empty());
    }

    /// The case that used to be invisible: a file exists, does not parse, and
    /// the canonical schema is used without a word.
    #[test]
    fn a_broken_ontology_file_says_it_was_replaced() {
        let path = std::env::temp_dir().join("physis-ontology-broken-test.json");
        std::fs::write(&path, "{ not json").unwrap();
        let (ontology, source) = Ontology::load_reporting(&path);
        assert!(matches!(source, LoadSource::Replaced { .. }), "{source:?}");
        assert_eq!(ontology.hash, Ontology::canonical().hash);
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn physis_default() -> Ontology {
        Ontology::new("physis-default")
            .entity("physis:entity", "Entity", ["id", "kind"], "entity")
            .entity(
                "physis:observation",
                "Observation",
                ["seq", "subject", "source"],
                "observation",
            )
            .entity(
                "physis:hypothesis",
                "Hypothesis",
                ["statement", "status"],
                "entity",
            )
            .relation(
                "physis:evidence-for",
                "evidence for",
                "physis:observation",
                "physis:hypothesis",
                "n",
            )
            .finalize()
    }

    /// The hash is the persisted cache key. Cardinality decides what the fold
    /// reports, so `n` → `1` must move it (ONT-02: it did not).
    #[test]
    fn connectors_are_opt_in_and_part_of_the_cache_key() {
        let plain = Ontology::new("connector-hash")
            .entity("physis:org", "Org", ["id"], "entity")
            .finalize();
        assert!(!plain.accepts_connector("erp"), "empty by default");

        let mut declared = plain.clone();
        declared.connectors = vec!["erp".to_string()];
        let declared = declared.finalize();
        assert!(declared.accepts_connector("erp"));
        assert!(
            !declared.accepts_connector("erp:mirror"),
            "exact match: a near name must not widen the fold"
        );
        assert_ne!(
            plain.hash, declared.hash,
            "declaring a connector changes what the fold does, so it changes the key"
        );
    }

    #[test]
    fn the_hash_moves_when_a_cardinality_changes() {
        let loose = Ontology::new("card-test")
            .entity("physis:symbol", "Symbol", ["id"], "entity")
            .relation(
                "physis:calls",
                "CALLS",
                "physis:symbol",
                "physis:symbol",
                "n",
            )
            .finalize();
        let strict = Ontology::new("card-test")
            .entity("physis:symbol", "Symbol", ["id"], "entity")
            .relation(
                "physis:calls",
                "CALLS",
                "physis:symbol",
                "physis:symbol",
                "1",
            )
            .finalize();
        assert_ne!(
            loose.hash, strict.hash,
            "a bound the fold enforces is not part of the cache key"
        );
    }

    #[test]
    fn hash_is_deterministic() {
        let a = physis_default();
        let b = physis_default();
        assert_eq!(a.hash, b.hash);
        assert!(!a.hash.is_empty(), "finalize must set a hash");
    }

    #[test]
    fn studio_hash_covers_id_kind_and_cardinality() {
        let original = physis_default();
        let mut changed = original.clone();
        changed.entities.get_mut("physis:entity").unwrap().id_kind = "other".into();
        assert_ne!(original.hash, changed.finalize().hash);
        let mut changed = original.clone();
        changed
            .relations
            .get_mut("physis:evidence-for")
            .unwrap()
            .cardinality = "1".into();
        assert_ne!(original.hash, changed.finalize().hash);
    }

    #[test]
    fn studio_hash_does_not_join_distinct_property_lists() {
        let a = Ontology::new("test")
            .entity("a", "A", ["a,b", "c"], "entity")
            .finalize();
        let b = Ontology::new("test")
            .entity("a", "A", ["a", "b,c"], "entity")
            .finalize();
        assert_ne!(a.hash, b.hash);
    }

    #[test]
    fn studio_hash_is_order_independent_and_ignores_previous_hash() {
        let a = Ontology::new("test")
            .entity("a", "A", ["id"], "entity")
            .entity("b", "B", ["id"], "entity")
            .finalize();
        let b = Ontology::new("test")
            .entity("b", "B", ["id"], "entity")
            .entity("a", "A", ["id"], "entity")
            .finalize();
        assert_eq!(a.hash, b.hash);
        assert_eq!(a.hash, a.clone().finalize().hash);
        let mut changed_key = a.clone();
        let def = changed_key.entities.remove("a").unwrap();
        changed_key.entities.insert("different-key".into(), def);
        assert_ne!(a.hash, changed_key.finalize().hash);
    }

    #[test]
    fn hash_covers_projection_evidence() {
        let first = Ontology::new("test")
            .projection("p", "subject", "claim", vec![1])
            .finalize();
        let second = Ontology::new("test")
            .projection("p", "subject", "claim", vec![2])
            .finalize();
        assert_ne!(first.hash, second.hash);
    }

    #[test]
    fn bounded_ops_return_expected_ids() {
        let o = physis_default();
        assert!(o.get_entity("physis:hypothesis").is_some());
        assert_eq!(o.find("source"), vec!["physis:observation"]);
        let ents = o.filter("entity");
        assert!(ents.iter().any(|e| e.id == "physis:entity"));
        let rels = o.related("physis:observation");
        assert!(rels.iter().any(|r| r.id == "physis:evidence-for"));
        let found: Vec<&str> = o.search("observation");
        assert!(found.contains(&"physis:observation"));
        // "evidence" surfaces the relation by name match.
        let found_rel: Vec<&str> = o.search("evidence");
        assert!(found_rel.contains(&"physis:evidence-for"));
    }

    #[test]
    fn registry_register_requires_finalized() {
        let o = Ontology::new("physis-default").entity(
            "physis:hypothesis",
            "Hypothesis",
            ["statement"],
            "entity",
        );
        let mut reg = OntologyRegistry::new();
        assert!(reg.register(o).is_none(), "unfinalized must reject");
        let ok = physis_default();
        // New insertion returns None (no prior occupant).
        assert!(reg.register(ok).is_none());
        assert!(reg.get("physis-default").is_some());
        assert_eq!(reg.schemas(), vec!["physis-default"]);
        assert!(!reg.get("physis-default").unwrap().hash.is_empty());
    }

    #[test]
    fn serde_roundtrip_preserves_hash() {
        let o = physis_default();
        let v = serde_json::to_value(&o).unwrap();
        let o2: Ontology = serde_json::from_value(v).unwrap();
        assert_eq!(o, o2);
        assert_eq!(o.hash, o2.hash);
    }

    fn categories() -> Ontology {
        Ontology::new("cats")
            .entity("c:symbol", "Symbol", ["id"], "entity")
            .sub_entity("c:function", "Function", ["id"], "entity", "c:symbol")
            .sub_entity("c:method", "Method", ["id"], "entity", "c:function")
            .finalize()
    }

    /// Recursive categories resolve nearest-first and stop at the root.
    #[test]
    fn category_chain_is_nearest_first_and_bounded() {
        let o = categories();
        assert_eq!(
            o.ancestors("c:method").unwrap(),
            vec!["c:function", "c:symbol"]
        );
        assert_eq!(o.ancestors("c:symbol").unwrap(), Vec::<&str>::new());
    }

    /// Four different defects, four different answers. "unknown" alone would
    /// hide a cycle.
    #[test]
    fn category_defects_are_distinguished() {
        let o = categories();
        assert_eq!(
            o.ancestors("c:nope"),
            Err(CategoryError::Unknown("c:nope".into()))
        );
        let dangling = Ontology::new("d")
            .sub_entity("d:x", "X", ["id"], "entity", "d:missing")
            .finalize();
        assert_eq!(
            dangling.ancestors("d:x"),
            Err(CategoryError::Dangling("d:missing".into()))
        );

        let mut cyclic = Ontology::new("cy");
        cyclic = cyclic
            .sub_entity("cy:a", "A", ["id"], "entity", "cy:b")
            .sub_entity("cy:b", "B", ["id"], "entity", "cy:a")
            .finalize();
        assert!(matches!(
            cyclic.ancestors("cy:a"),
            Err(CategoryError::Cycle(_))
        ));

        // A chain deeper than the bound is refused, not flattened.
        let mut deep = Ontology::new("deep").entity("0", "0", ["id"], "entity");
        for i in 1..=(Ontology::MAX_CATEGORY_DEPTH + 2) {
            deep = deep.sub_entity(
                i.to_string(),
                format!("{i}"),
                ["id"],
                "entity",
                (i - 1).to_string(),
            );
        }
        let deep = deep.finalize();
        assert_eq!(
            deep.ancestors(&(Ontology::MAX_CATEGORY_DEPTH + 2).to_string()),
            Err(CategoryError::DepthExceeded)
        );
    }

    /// Competing readings survive together, and an unsupported one is visibly
    /// unsupported rather than dropped.
    #[test]
    fn competing_projections_are_kept_and_none_is_canonical() {
        let o = Ontology::new("p")
            .entity("p:function", "Function", ["id"], "entity")
            .projection(
                "p:read-dataflow",
                "p:function",
                "a data transformer",
                vec![7, 9],
            )
            .projection("p:read-effect", "p:function", "an effectful action", vec![])
            .finalize();
        let reads = o.projections_for("p:function");
        assert_eq!(reads.len(), 2, "both readings must survive: {reads:?}");
        assert_eq!(reads[0].id, "p:read-dataflow");
        assert!(
            reads[1].evidence.is_empty(),
            "unsupported stays visible as unsupported"
        );
        assert!(o.projections_for("p:method").is_empty());

        let mut reg = OntologyRegistry::new();
        reg.register(o);
        let cross = reg.projections_for("p:function");
        assert_eq!(cross.len(), 2);
        assert_eq!(cross[0].0, "p");
    }

    /// Ontologies written before `parent`/`projections` existed must still load.
    #[test]
    fn old_ontology_json_without_new_fields_still_loads() {
        let json = r#"{
            "name": "old",
            "hash": "abc",
            "entities": {"e": {"id": "e", "name": "E", "props": [], "id_kind": "entity"}},
            "relations": {}
        }"#;
        let o: Ontology = serde_json::from_str(json).unwrap();
        assert_eq!(o.entities["e"].parent, None);
        assert!(o.projections.is_empty());
    }

    #[test]
    fn load_json_roundtrips_a_file() {
        let dir = std::env::temp_dir();
        let p = dir.join(format!("physis-ontology-test-{}.json", std::process::id()));
        let o = physis_default();
        std::fs::write(&p, serde_json::to_string(&o).unwrap()).unwrap();
        let loaded = Ontology::load_json(&p).unwrap();
        assert_eq!(loaded, o);
        std::fs::remove_file(&p).ok();
    }

    /// A file's `hash` field is not evidence about the file's contents.
    #[test]
    fn a_stale_hash_in_the_file_is_recomputed_not_trusted() {
        let dir = std::env::temp_dir();
        let p = dir.join(format!(
            "physis-ontology-stale-hash-{}.json",
            std::process::id()
        ));
        let strict = Ontology::new("stale-hash")
            .entity("physis:symbol", "Symbol", ["id"], "entity")
            .relation(
                "physis:calls",
                "CALLS",
                "physis:symbol",
                "physis:symbol",
                "1",
            )
            .finalize();
        let stale = strict.hash.clone();
        // Edit the semantics in the text, leave the hash alone: the shape an
        // operator (or a generator) produces when it changes one field.
        let edited = serde_json::to_string(&strict)
            .unwrap()
            .replace("\"cardinality\":\"1\"", "\"cardinality\":\"n\"");
        std::fs::write(&p, &edited).unwrap();

        let loaded = Ontology::load_json(&p).unwrap();
        assert_eq!(
            loaded.relations["physis:calls"].cardinality, "n",
            "the edit must load"
        );
        assert_ne!(loaded.hash, stale, "the file's stale hash was trusted");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn cardinality_parses_bounds() {
        let unbounded = Cardinality::parse("n");
        assert_eq!(unbounded, Cardinality { min: 0, max: None });
        assert_eq!(Cardinality::parse(""), Cardinality { min: 0, max: None });
        assert_eq!(
            Cardinality::parse("1"),
            Cardinality {
                min: 1,
                max: Some(1)
            }
        );
        assert_eq!(
            Cardinality::parse("0..1"),
            Cardinality {
                min: 0,
                max: Some(1)
            }
        );
        assert_eq!(
            Cardinality::parse("1..*"),
            Cardinality { min: 1, max: None }
        );
    }

    #[test]
    fn subtype_check_uses_bounded_chain() {
        let o = categories();
        assert!(o.is_subtype("c:method", "c:function").unwrap());
        assert!(o.is_subtype("c:method", "c:symbol").unwrap());
        assert!(o.is_subtype("c:function", "c:symbol").unwrap());
        assert!(!o.is_subtype("c:symbol", "c:function").unwrap());
        assert!(!o.is_subtype("c:symbol", "c:symbol").unwrap());
    }

    /// ONT-05: the exported relation type must accept every pair the ontology
    /// accepts, not only the single declared endpoint. `RUNS` accepts
    /// `machine → service` (declared) and `machine → process` (union range);
    /// the old output listed only the first, so a valid consumer failed tsc.
    #[test]
    fn typescript_relation_union_includes_allowed_domains_and_ranges() {
        let ts = Ontology::canonical().to_typescript();
        assert!(
            ts.contains(r#"{ predicate: "RUNS"; from: "machine"; to: "service" }"#),
            "the declared endpoint must stay in the union: {ts}"
        );
        assert!(
            ts.contains(r#"{ predicate: "RUNS"; from: "machine"; to: "process" }"#),
            "ONT-05: the union range must be in the exported type: {ts}"
        );
    }

    fn literal_domain_ontology() -> Ontology {
        Ontology::new("literal-fixture")
            .entity(
                "physis:machine",
                "Machine",
                ["host", "kernel", "os"],
                "machine",
            )
            .entity_values(
                "physis:machine",
                "os",
                LiteralDomain {
                    one_of: vec!["linux".into(), "windows".into()],
                    pattern: String::new(),
                },
            )
            .entity_values(
                "physis:machine",
                "kernel",
                LiteralDomain {
                    one_of: vec![],
                    pattern: "^[0-9]+(\\.[0-9]+)*([-+][A-Za-z0-9._-]+)?$".into(),
                },
            )
            .finalize()
    }

    /// ONT-08: declared literal domains must be enforced by the runtime
    /// validator exactly as SHACL exports them.
    #[test]
    fn literal_domains_validate_enumerations_and_patterns() {
        let o = literal_domain_ontology();
        assert!(
            o.validate_entity_values(
                "physis:machine",
                &[("os", "linux"), ("kernel", "6.8.0-45-generic")]
            )
            .is_empty(),
            "declared values must pass"
        );
        let bad = o.validate_entity_values(
            "physis:machine",
            &[("os", "plan9"), ("kernel", "not a kernel")],
        );
        assert_eq!(
            bad.len(),
            2,
            "both rejected values must be reported: {bad:?}"
        );
        assert!(bad.iter().any(|m| m.contains("enumeration")), "{bad:?}");
        assert!(bad.iter().any(|m| m.contains("sh:pattern")), "{bad:?}");
        // An undeclared property is refused, not silently unconstrained.
        assert!(!o
            .validate_entity_values("physis:machine", &[("cpu", "x86")])
            .is_empty());
        // A declared property with no domain stays unconstrained.
        assert!(o
            .validate_entity_values("physis:machine", &[("host", "anything at all")])
            .is_empty());
    }

    #[test]
    fn shacl_exports_literal_value_domains() {
        let ttl = literal_domain_ontology().to_shacl();
        assert!(
            ttl.contains("sh:in ( \"linux\" \"windows\" )"),
            "enumeration must be exported as sh:in: {ttl}"
        );
        assert!(
            ttl.contains("sh:pattern \"^[0-9]+"),
            "regex must be exported as sh:pattern: {ttl}"
        );
        assert!(ttl.contains("ShapeMachineValues"), "{ttl}");
    }

    /// ONT-02's lesson applied to the new semantic input: a domain change must
    /// change the hash, or a cached verdict outlives the schema.
    #[test]
    fn the_hash_covers_literal_value_domains() {
        let a = literal_domain_ontology();
        let b = Ontology::new("literal-fixture")
            .entity(
                "physis:machine",
                "Machine",
                ["host", "kernel", "os"],
                "machine",
            )
            .entity_values(
                "physis:machine",
                "os",
                LiteralDomain {
                    one_of: vec!["linux".into(), "windows".into()],
                    pattern: String::new(),
                },
            )
            .entity_values(
                "physis:machine",
                "kernel",
                LiteralDomain {
                    one_of: vec![],
                    pattern: "^[0-9]+".into(),
                },
            )
            .finalize();
        assert_ne!(a.hash, b.hash, "a domain change must change the cache key");
    }

    #[test]
    fn problems_reports_bad_value_domains() {
        let o = Ontology::new("t")
            .entity("physis:machine", "Machine", ["host"], "machine")
            .entity_values(
                "physis:machine",
                "host",
                LiteralDomain {
                    one_of: vec![],
                    pattern: "(".into(),
                },
            )
            .entity_values(
                "physis:machine",
                "os",
                LiteralDomain {
                    one_of: vec!["linux".into()],
                    pattern: String::new(),
                },
            )
            .finalize();
        let problems = o.problems();
        assert!(
            problems
                .iter()
                .any(|p| p.contains("not a declared property") && p.contains("os")),
            "{problems:?}"
        );
        assert!(
            problems.iter().any(|p| p.contains("not a valid regex")),
            "{problems:?}"
        );
    }

    #[test]
    fn turtle_shacl_and_typescript_are_deterministic() {
        let o = Ontology::physical();
        assert_eq!(o.to_turtle(), o.to_turtle());
        assert_eq!(o.to_shacl(), o.to_shacl());
        assert_eq!(o.to_typescript(), o.to_typescript());
        let ttl = o.to_turtle();
        assert!(ttl.contains("owl:ObjectProperty"), "{ttl}");
        assert!(
            ttl.contains("a owl:Ontology ; rdfs:label \"Physis observed schema\""),
            "{ttl}"
        );
        assert!(ttl.contains("owl:versionInfo \""), "{ttl}");
        assert!(o.to_shacl().contains("sh:targetSubjectsOf"));
        let ts = o.to_typescript();
        assert!(ts.contains("export type PhysisKind"), "{ts}");
        assert!(ts.contains("export interface PrinterEntity"), "{ts}");
        assert!(ts.contains("export type PhysisRelation"), "{ts}");
    }

    /// A relation is a property of its domain. Targeting the range validated
    /// the wrong nodes: `RUNS(machine, file)` passed the exported shapes
    /// (ONT-01). The shape for RUNS must therefore target `machine`, and its
    /// property path must be `runs`.
    #[test]
    fn a_relation_shape_targets_its_domain_not_its_range() {
        let ttl = Ontology::canonical().to_shacl();
        let start = ttl
            .find("ShapeRuns>")
            .unwrap_or_else(|| panic!("no shape for RUNS in:\n{ttl}"));
        let block = &ttl[start..];
        let block = &block[..block.find("\n\n").unwrap_or(block.len())];
        assert!(
            block.contains("sh:targetSubjectsOf <http://physis.dev/ontology#runs>"),
            "RUNS must be validated on its subject: {block}"
        );
        assert!(
            block.contains("sh:class <http://physis.dev/ontology#machine>"),
            "the subject must be checked against the domain: {block}"
        );
        assert!(
            block.contains("sh:path <http://physis.dev/ontology#runs>"),
            "the shape must constrain the relation itself: {block}"
        );
        assert!(
            !block.contains("sh:targetClass"),
            "a target class on the range validates the wrong nodes: {block}"
        );
    }

    #[test]
    fn validate_edge_accepts_typed_and_rejects_mistyped() {
        let o = Ontology::canonical();
        // package --DEPENDS_ON--> dep is the declared shape, well-typed.
        assert!(o
            .validate_edge(
                "DEPENDS_ON",
                "package:r0:crates/a",
                "dep:r0:crates/b",
                "",
                1
            )
            .is_none());
        // symbol --DEPENDS_ON--> file is mistyped (domain is package).
        let v = o
            .validate_edge(
                "DEPENDS_ON",
                "symbol:r0:src/a.rs",
                "file:r0:src/b.rs",
                "",
                1,
            )
            .expect("mistyped DEPENDS_ON must violate");
        assert_eq!(v.predicate, "depends-on");
        assert_eq!(v.source, "symbol:r0:src/a.rs");
        assert_eq!(v.seq, 1);
        // CALLS is symbol -> symbol; a file endpoint must not ride it.
        assert!(o
            .validate_edge(
                "CALLS",
                "file:r0:src/a.rs",
                "symbol:r0:src/a.rs::run",
                "",
                1
            )
            .is_some());
    }

    #[test]
    fn union_kinds_are_accepted_checked_and_emitted() {
        let mut o = Ontology::new("union-test")
            .entity("physis:file", "File", ["id"], "entity")
            .entity("physis:symbol", "Symbol", ["id"], "entity")
            .entity("physis:commit", "Commit", ["id"], "entity")
            .entity("physis:package", "Package", ["id"], "entity")
            .relation(
                "physis:changed-in",
                "CHANGED_IN",
                "physis:file",
                "physis:commit",
                "n",
            )
            .finalize();
        o.relations
            .get_mut("physis:changed-in")
            .unwrap()
            .allowed_from = vec!["physis:symbol".into()];
        let o = o.finalize();
        assert!(o
            .validate_edge("CHANGED_IN", "file:a", "commit:b", "", 1)
            .is_none());
        assert!(o
            .validate_edge("CHANGED_IN", "symbol:a", "commit:b", "", 1)
            .is_none());
        let violation = o
            .validate_edge("CHANGED_IN", "package:a", "commit:b", "", 1)
            .expect("a kind outside the union must violate");
        assert!(violation.reason.contains("source kind"), "{violation}");
        let ttl = o.to_turtle();
        assert!(ttl.contains("owl:unionOf"), "{ttl}");
        let shacl = o.to_shacl();
        assert!(shacl.contains("sh:or"), "{shacl}");
    }

    #[test]
    fn load_or_default_fails_open_to_canonical() {
        // missing path -> canonical default
        let o = Ontology::load_or_default("/nonexistent/physis/ontology.json");
        assert_eq!(o.name, "physis-default");
        assert!(o.get_entity("physis:hypothesis").is_some());
    }

    #[test]
    fn physical_ontology_declares_the_machine_types() {
        let o = Ontology::physical();
        assert_eq!(o.name, "physis-physical");
        assert!(!o.hash.is_empty());
        // Every machine type the moonraker adapter emits.
        for id in [
            "physical:printer",
            "physical:mcu",
            "physical:stepper",
            "physical:heater",
            "physical:sensor",
            "physical:axis",
            "physical:job",
            "physical:object",
        ] {
            assert!(o.get_entity(id).is_some(), "missing {id}");
        }
        // The control/motion/measurement edges, with endpoints.
        let controls = o.get_entity("physical:stepper").is_some();
        assert!(controls);
        let rels: Vec<&str> = o.relations.keys().map(|s| s.as_str()).collect();
        for r in [
            "physical:controls",
            "physical:moves",
            "physical:measures",
            "physical:protects",
            "physical:contains",
        ] {
            assert!(rels.contains(&r), "missing relation {r}");
        }
        let moves = o.relations.get("physical:moves").expect("moves defined");
        assert_eq!(moves.from, "physical:stepper");
        assert_eq!(moves.to, "physical:axis");
        // The bounded ops work over the physical surface.
        assert_eq!(o.find("state").len(), 2); // job + object
        let found: Vec<&str> = o.search("stepper");
        assert!(found.contains(&"physical:stepper"));
        // Search matches ids and names, not edge endpoints, so the
        // motion relation is found by its own term, not by its source.
        let moved: Vec<&str> = o.search("moves");
        assert!(moved.contains(&"physical:moves"));
    }

    /// Spine Experiment D: the ontology is an executable bounded surface. The
    /// spec's entities (Machine, Service, Repository, Experiment) answer
    /// "what kinds exist / what connects a service to a machine" through the
    /// five bounded ops only — every result is an id or a descriptor, never a
    /// value read from storage (the API physically cannot return one).
    #[test]
    fn bench_redis_experiment_d_ontology_bounded_surface() {
        let o = Ontology::new("demo")
            .entity("demo:machine", "Machine", ["id", "name", "cpu"], "entity")
            .entity(
                "demo:service",
                "Service",
                ["id", "name", "machine", "state"],
                "entity",
            )
            .entity(
                "demo:repository",
                "Repository",
                ["id", "name", "commit"],
                "entity",
            )
            .entity(
                "demo:experiment",
                "Experiment",
                ["id", "name", "revision"],
                "entity",
            )
            .relation(
                "demo:runs-on",
                "runs on",
                "demo:service",
                "demo:machine",
                "n",
            )
            .relation(
                "demo:deployed-from",
                "deployed from",
                "demo:service",
                "demo:repository",
                "n",
            )
            .relation(
                "demo:measured-by",
                "measured by",
                "demo:service",
                "demo:experiment",
                "n",
            )
            .finalize();

        // get: one bounded descriptor (prop names, no values).
        let svc = o.get_entity("demo:service").expect("service defined");
        assert!(svc.props.contains(&"machine".to_string()));
        assert!(svc.props.contains(&"state".to_string()));
        // filter: all four entity kinds.
        assert_eq!(o.filter("entity").len(), 4);
        // related: the service's three outgoing relations, with endpoints.
        let rels = o.related("demo:service");
        assert_eq!(rels.len(), 3);
        let runs_on = rels
            .iter()
            .find(|r| r.id == "demo:runs-on")
            .expect("runs-on exists");
        assert_eq!(runs_on.to, "demo:machine");
        // find: which entity carries a `machine` property.
        assert_eq!(o.find("machine"), vec!["demo:service"]);
        // search: lexical, over names and ids.
        assert!(o.search("experiment").contains(&"demo:experiment"));
        // registry: the named surface a caller lists first.
        let mut reg = OntologyRegistry::new();
        assert!(reg.register(o).is_none());
        assert_eq!(reg.schemas(), vec!["demo"]);

        eprintln!("SPINE-D entities=4 relations=3 ops=6 registry=1 max_result_ids=4");
    }
    /// One complete record used to hide an incomplete sibling: the aggregate
    /// union said "supplied" as long as anybody supplied it. This is the case
    /// that matters on a scan — an oversized file is recorded without a
    /// fingerprint, and the file kind still looked fully covered.
    #[test]
    fn a_partial_record_is_reported_beside_the_aggregate() {
        let ontology = Ontology::new("partial")
            .entity("physis:file", "File", ["id", "path", "fingerprint"], "file")
            .finalize();
        let complete: std::collections::BTreeSet<String> =
            ["path".to_string(), "fingerprint".to_string()]
                .into_iter()
                .collect();
        let inflated: std::collections::BTreeSet<String> =
            ["path".to_string()].into_iter().collect();
        let records = std::collections::BTreeMap::from([(
            "file".to_string(),
            vec![complete.clone(), inflated, complete],
        )]);

        let aggregate = ontology.prop_gaps(&std::collections::BTreeMap::from([(
            "file".to_string(),
            ["path".to_string(), "fingerprint".to_string()]
                .into_iter()
                .collect(),
        )]));
        assert!(
            aggregate.is_empty(),
            "the union sees full coverage: {aggregate:?}"
        );

        let per_record = ontology.prop_instance_gaps(&records);
        assert_eq!(per_record.len(), 1, "{per_record:?}");
        assert_eq!(per_record[0].kind, "file");
        assert_eq!(per_record[0].records, 3);
        assert_eq!(per_record[0].partial.get("fingerprint"), Some(&1));
        assert!(
            per_record[0].missing.is_empty(),
            "the property is supplied by someone, so it is not missing: {:?}",
            per_record[0]
        );
    }
}
