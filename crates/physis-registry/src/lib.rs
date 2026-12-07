//! physis-registry: module discovery/descriptor for the runtime.
//!
//! Goal (Stage 5 / Step 5): the HUD, CLI and agents ask one question —
//! "what modules exist?" — and get back stable descriptors with health,
//! capabilities, object kinds and actions.
//!
//! No IO on its own. A crate that wants to be discoverable calls
//! `register!` or adds its `ModuleDescriptor` to `REGISTRY` via
//! `register_descriptor`. `Runtime` (or a future module loader) calls
//! `registry()`.
//!
//! Design notes:
//! - Descriptors are compile-time constants where possible; `register!`
//!   expands to a static pushed into the process-wide registry at first use.
//! - To avoid `ctor`/lock-ordering surprises, registration happens lazily
//!   inside `registry()` which also scans workspace Cargo metadata for crates
//!   that are *installed* but *unregistered* (placeholder entries).
//! - Statuses live here so the HUD can render DISABLED/RESEARCH/EXPERIMENTAL
//!   rows without guessing.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use physis_config::env::Env;
use physis_kernel::stable_id;
use serde::{Deserialize, Serialize};

/// Lifecycle/health of a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModuleStatus {
    /// Live in the workspace, linked and tested.
    Available,
    /// Linked but experimental; use before stability proven.
    Experimental,
    /// Legacy adapter kept for backward compatibility.
    Legacy,
    /// Installed but disabled (profiles / opt-in).
    Disabled,
    /// Health degraded (tests or compile failing).
    Degraded,
    /// Missing expected dependency.
    Blocked,
    /// Research-only; not on the default profile.
    Research,
    /// Unknown and ignored — forbidden; surfaces as a registry bug.
    UnknownAndIgnored,
}

/// Stable identity + metadata for one module.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleDescriptor {
    pub id: String,
    pub name: String,
    pub version: String,
    pub repository: String,
    /// physis-kernel | physis-world | physis-reasoning | physis-neural
    /// physis-agents | physis-ui | physis-machines | physis-applications
    /// physis-connectors | physis-research | physis-fleet | physis-next
    pub category: String,
    /// Human-readable capability summary.
    pub capabilities: Vec<String>,
    /// Other module ids this one depends on.
    pub dependencies: Vec<String>,
    pub status: ModuleStatus,
    /// Commands/lenses/actions this module exposes to the HUD.
    pub commands: Vec<String>,
    pub object_kinds: Vec<String>,
    pub lenses: Vec<String>,
    pub actions: Vec<String>,
    /// Optional link to the quarry repo that owns this module (federation).
    pub quarry: Option<String>,
    /// Commit / version pinned at build or release.
    pub commit: Option<String>,
}

/// One row in the global module registry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryEntry {
    pub descriptor: ModuleDescriptor,
    pub entry_id: String,
    pub status: ModuleStatus,
}

/// Process-wide registry of modules.
#[derive(Default)]
pub struct ModuleRegistry {
    by_id: BTreeMap<String, RegistryEntry>,
}

static REGISTRY: OnceLock<ModuleRegistry> = OnceLock::new();

impl ModuleRegistry {
    /// Build an owned registry by running discovery now.
    ///
    /// This is the constructor surfaces should use: it takes no process-global
    /// state, so a `Runtime` (or a test) can hold a registry scoped to its own
    /// workspace instead of sharing one immutable global. [`ModuleRegistry::get`]
    /// remains as the cached default for entrypoints that genuinely want one.
    pub fn discover() -> Self {
        build()
    }

    /// Cached process-wide registry. Convenience for entrypoints only —
    /// library code should hold its own [`ModuleRegistry::discover`] value so
    /// two workspaces in one process cannot observe each other's state.
    pub fn get() -> &'static ModuleRegistry {
        REGISTRY.get_or_init(build)
    }

    pub fn modules(&self) -> impl Iterator<Item = &ModuleDescriptor> {
        self.by_id.values().map(|e| &e.descriptor)
    }

    pub fn module(&self, id: &str) -> Option<&ModuleDescriptor> {
        self.by_id.get(id).map(|e| &e.descriptor)
    }

    /// Number of registered modules.
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }
}

fn build() -> ModuleRegistry {
    let mut reg = ModuleRegistry::default();
    // Per-build sequence, not a process-global counter: two registries built in
    // one process must agree on entry ids, or the same module would get a
    // different identity depending on which workspace asked first.
    let mut seq: u64 = 0;
    for d in registered_descriptors() {
        insert(&mut reg, d, &mut seq);
    }
    for d in discover_workspace_placeholders() {
        insert(&mut reg, d, &mut seq);
    }
    for d in harness_adapters() {
        insert(&mut reg, d, &mut seq);
    }
    reg
}

fn insert(reg: &mut ModuleRegistry, d: ModuleDescriptor, seq: &mut u64) {
    *seq += 1;
    let entry_id = stable_id(&[&d.id, &seq.to_string()]);
    let status = d.status;
    reg.by_id.entry(d.id.clone()).or_insert(RegistryEntry {
        descriptor: d,
        entry_id,
        status,
    });
}

/// Hard-coded descriptors for crates that self-register. This list is the
/// source of truth for `physis modules` until a workspace-level manifest
/// drives discovery from within the crate graph.
fn registered_descriptors() -> Vec<ModuleDescriptor> {
    vec![
        ModuleDescriptor {
            id: "physis-kernel".into(),
            name: "Physis Kernel".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-kernel".into(),
            capabilities: vec![
                "identity".into(),
                "observation".into(),
                "facts".into(),
                "relations".into(),
                "deltas".into(),
                "events".into(),
                "revisions".into(),
                "invariants".into(),
            ],
            dependencies: vec![],
            status: ModuleStatus::Available,
            commands: vec!["physis modules".into()],
            object_kinds: vec!["observation".into(), "fact".into(), "entity".into()],
            lenses: vec!["Overview".into(), "Provenance".into(), "Raw".into()],
            actions: vec!["inspect".into()],
            quarry: None,
            commit: Some(env!("CARGO_PKG_VERSION").into()),
        },
        ModuleDescriptor {
            id: "physis-steer".into(),
            name: "Physis Steering".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "steering".into(),
                "counterfactual branches".into(),
                "constraints".into(),
            ],
            dependencies: vec![
                "physis-kernel".into(),
                "physis-query".into(),
                "physis-ontology".into(),
            ],
            status: ModuleStatus::Experimental,
            commands: vec!["physis steer".into()],
            object_kinds: vec!["branch".into(), "constraint".into()],
            lenses: vec!["Steering".into()],
            actions: vec!["evaluate".into()],
            quarry: None,
            commit: Some(env!("CARGO_PKG_VERSION").into()),
        },
        ModuleDescriptor {
            id: "physis-store".into(),
            name: "Physis Store".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-world".into(),
            capabilities: vec![
                "append-only logs".into(),
                "events".into(),
                "revisions".into(),
                "replay".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Available,
            commands: vec![],
            object_kinds: vec!["observation".into(), "event".into(), "revision".into()],
            lenses: vec!["History".into(), "Raw".into()],
            actions: vec![],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-discover".into(),
            name: "Physis Discover".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-world".into(),
            capabilities: vec![
                "filesystem scan".into(),
                "cargo metadata".into(),
                "rust symbols".into(),
                "tests".into(),
                "git".into(),
                "dependencies".into(),
                "host census".into(),
                "desktop activity".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Experimental,
            commands: vec![
                "physis observe".into(),
                "physis host".into(),
                "physis activity".into(),
            ],
            object_kinds: vec![
                "file".into(),
                "dir".into(),
                "symbol".into(),
                "package".into(),
                "commit".into(),
                "machine".into(),
                "service".into(),
                "process".into(),
                "socket".into(),
                "activity".into(),
                "app".into(),
                "window".into(),
            ],
            lenses: vec!["Overview".into(), "Graph".into(), "Delta".into()],
            actions: vec!["observe".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-query".into(),
            name: "Physis Query".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-world".into(),
            capabilities: vec![
                "lookup".into(),
                "dependency traversal".into(),
                "provenance".into(),
                "temporal filter".into(),
                "substring search".into(),
                "context packets".into(),
            ],
            dependencies: vec!["physis-kernel".into(), "physis-geo".into()],
            status: ModuleStatus::Available,
            commands: vec![
                "physis query".into(),
                "physis context".into(),
                "physis answer".into(),
            ],
            object_kinds: vec!["entity".into(), "relation".into()],
            lenses: vec!["Dependencies".into(), "Relations".into(), "Temporal".into()],
            actions: vec!["query".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-projection".into(),
            name: "Physis Projection".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-world".into(),
            capabilities: vec!["BM25".into(), "projection trait".into()],
            dependencies: vec!["physis-query".into()],
            status: ModuleStatus::Available,
            commands: vec![],
            object_kinds: vec!["file".into()],
            lenses: vec!["Content".into(), "Raw".into()],
            actions: vec!["search".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-machines".into(),
            name: "Physis Machines".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-machines".into(),
            capabilities: vec![
                "domain reducers".into(),
                "primitive reduction".into(),
                "coherence scoring".into(),
                "OEE".into(),
                "semiotic grid".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Experimental,
            commands: vec![],
            object_kinds: vec!["primitive".into(), "observation".into()],
            lenses: vec!["Primitives".into(), "Coherence".into()],
            actions: vec!["reduce".into()],
            quarry: Some("https://github.com/ilPez00/physis-impossible".into()),
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-classify".into(),
            name: "Physis Classify".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-classify".into(),
            capabilities: vec![
                "text to domain×mode cell".into(),
                "explicit unknown below the floor".into(),
                "degraded when the embedder is not semantic".into(),
                "measured refinement passes (off by default)".into(),
            ],
            dependencies: vec!["physis-projection".into()],
            status: ModuleStatus::Experimental,
            commands: vec![],
            // `entry`/`belief`/`goal` are not ontology kinds: a scored entry is a
            // concept, a belief is a claim, a goal is a task. The registry names
            // the kinds the engine can look up, not the module's own nouns.
            object_kinds: vec!["cell".into(), "concept".into()],
            lenses: vec!["Axis".into(), "Scores".into()],
            actions: vec!["classify".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-coherence".into(),
            name: "Physis Coherence".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "belief graph folded from a log".into(),
                "contradictions reported, not resolved".into(),
                "support cycles and dangling edges".into(),
                "containment as the holarchy".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Experimental,
            commands: vec![],
            object_kinds: vec!["claim".into(), "contradiction".into(), "relation".into()],
            lenses: vec!["Contradictions".into(), "Holarchy".into()],
            actions: vec!["register".into(), "snapshot".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-goals".into(),
            name: "Physis Goals".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "goal board folded from a log".into(),
                "progress measured or absent, never assumed".into(),
                "planned vs unmeasured".into(),
                "charge-governed day (doable vs deferred)".into(),
                "stall detection that is not 'no movement'".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Experimental,
            commands: vec![],
            object_kinds: vec!["task".into(), "event".into()],
            lenses: vec!["Plan".into(), "Today".into()],
            actions: vec!["ingest".into(), "act".into(), "plan".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-dream".into(),
            name: "Physis Dream".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "candidate futures recombined from goals".into(),
                "seeded and reproducible".into(),
                "fixed move vocabulary".into(),
                "no goals means no dreams".into(),
            ],
            dependencies: vec![],
            status: ModuleStatus::Experimental,
            commands: vec![],
            // A dream is a candidate future: the ontology already has a word
            // for that, and inventing `dream` as a kind would make it
            // unlookupable.
            object_kinds: vec!["prediction".into()],
            lenses: vec!["Candidates".into()],
            actions: vec!["generate".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-reasoning".into(),
            name: "Physis Reasoning".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "hypothesis".into(),
                "evidence".into(),
                "prediction".into(),
                "contradiction".into(),
                "fitness".into(),
                "coherence".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Available,
            commands: vec!["physis hypothesis".into()],
            object_kinds: vec![
                "hypothesis".into(),
                "evidence".into(),
                "contradiction".into(),
                "prediction".into(),
            ],
            lenses: vec!["Evidence".into(), "Coherence".into(), "Invariants".into()],
            actions: vec!["inspect".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-delta".into(),
            name: "Physis Delta".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "semantic delta".into(),
                "lexical diff".into(),
                "embedder trait".into(),
            ],
            dependencies: vec!["physis-kernel".into(), "physis-reasoning".into()],
            status: ModuleStatus::Available,
            commands: vec![],
            object_kinds: vec!["delta".into()],
            lenses: vec!["Delta".into(), "Raw".into()],
            actions: vec![],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-geo".into(),
            name: "Physis Geo".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "bounded geo query".into(),
                "as-of theatre view".into(),
                "source payload parsing".into(),
            ],
            dependencies: vec![],
            status: ModuleStatus::Available,
            commands: vec![],
            object_kinds: vec!["geo".into()],
            lenses: vec!["Theatre".into(), "Raw".into()],
            actions: vec![],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-cognition".into(),
            name: "Physis Cognition".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "decision engine".into(),
                "escalation cascade".into(),
                "tier-0 deterministic".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Experimental,
            commands: vec![],
            object_kinds: vec!["decision".into(), "trace".into()],
            lenses: vec!["Cascade".into()],
            actions: vec![],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-language".into(),
            name: "Physis Language Organs".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "controlled English/Italian/formal perception".into(),
                "bounded Horn inference".into(),
                "independent proof replay".into(),
                "explicit semantic gaps and contradiction evidence".into(),
            ],
            dependencies: vec![],
            status: ModuleStatus::Experimental,
            commands: vec![
                "physis language".into(),
                "physis describe --area language".into(),
            ],
            object_kinds: vec![
                "language-source".into(),
                "proposition".into(),
                "proof".into(),
            ],
            lenses: vec!["Ontologies".into(), "Objects".into(), "Graph".into()],
            actions: vec![
                "inspect".into(),
                "normalize".into(),
                "infer".into(),
                "explain".into(),
            ],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-argumentation".into(),
            name: "Physis Argumentation".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "ASPIC+ defeasible deliberation".into(),
                "pickaxe-rs adapter".into(),
                "grounded/preferred/stable semantics".into(),
                "argue/why-not/what-changes-if queries".into(),
                "derived receipts for accepted/undecided conclusions".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Experimental,
            commands: vec![],
            // pickaxe-rs theories and arguments are library values, not world
            // entities: nothing emits `theory:`/`argument:` ids. Declaring them
            // here made the ontology gate fail for kinds no producer creates.
            object_kinds: vec!["claim".into()],
            lenses: vec!["Deliberation".into()],
            actions: vec!["argue".into(), "why-not".into(), "what-changes-if".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-agent".into(),
            name: "Physis Agent".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-agents".into(),
            capabilities: vec!["tool schemas".into(), "MCP".into()],
            dependencies: vec!["physis-kernel".into(), "physis-runtime".into()],
            status: ModuleStatus::Experimental,
            commands: vec!["physis agent".into()],
            object_kinds: vec!["task".into()],
            lenses: vec!["Context".into()],
            actions: vec!["delegate".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-task".into(),
            name: "Physis Task".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-agents".into(),
            capabilities: vec!["worktree tasks".into(), "invariant verify".into()],
            dependencies: vec!["physis-kernel".into(), "physis-runtime".into()],
            status: ModuleStatus::Experimental,
            commands: vec!["physis task".into()],
            object_kinds: vec!["task".into()],
            lenses: vec!["Diff".into(), "Tests".into()],
            actions: vec!["create".into(), "verify".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-act".into(),
            name: "Physis Act".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-world".into(),
            capabilities: vec![
                "typed actions".into(),
                "preview".into(),
                "execute".into(),
                "verify".into(),
                "undo".into(),
            ],
            dependencies: vec![],
            status: ModuleStatus::Experimental,
            commands: vec!["physis act".into()],
            object_kinds: vec!["transaction".into()],
            lenses: vec!["Transactions".into()],
            actions: vec!["apply".into(), "undo".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-interface".into(),
            name: "Physis Typed Interface".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-world".into(),
            capabilities: vec![
                "source-labelled claims".into(),
                "bounded evidence proofs".into(),
                "local transcript routing".into(),
            ],
            dependencies: vec![
                "physis-kernel".into(),
                "physis-store".into(),
                "physis-act".into(),
            ],
            status: ModuleStatus::Experimental,
            commands: vec!["physis jarvis".into()],
            object_kinds: vec!["claim".into(), "concept".into()],
            lenses: vec!["Ontologies".into()],
            actions: vec!["assert".into(), "verify".into(), "preview sort".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-runtime".into(),
            name: "Physis Runtime".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-world".into(),
            capabilities: vec![
                "observe".into(),
                "query".into(),
                "context".into(),
                "diff".into(),
                "architecture".into(),
                "bm25_search".into(),
                "registry".into(),
            ],
            dependencies: vec![
                "physis-store".into(),
                "physis-discover".into(),
                "physis-query".into(),
                "physis-projection".into(),
                "physis-registry".into(),
            ],
            status: ModuleStatus::Available,
            commands: vec![
                "physis observe".into(),
                "physis query".into(),
                "physis context".into(),
                "physis diff".into(),
                "physis modules".into(),
            ],
            object_kinds: vec!["file".into(), "symbol".into(), "hypothesis".into()],
            lenses: vec!["Overview".into(), "Graph".into(), "Context".into()],
            actions: vec!["inspect".into(), "search".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-world".into(),
            name: "Physis World".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-world".into(),
            capabilities: vec!["federation shell".into(), "quarry re-exports".into()],
            dependencies: vec!["physis-kernel".into(), "physis-runtime".into()],
            status: ModuleStatus::Available,
            commands: vec!["physis modules".into()],
            object_kinds: vec!["module".into(), "world".into()],
            lenses: vec!["Modules".into(), "Objects".into()],
            actions: vec!["inspect".into(), "run".into()],
            quarry: Some("https://github.com/ilPez00/physis-core".into()),
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-search".into(),
            name: "Physis Search".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-projection".into(),
            capabilities: vec![
                "BM25".into(),
                "token packing".into(),
                "context budget".into(),
                "citation prompt".into(),
            ],
            dependencies: vec!["physis-query".into(), "physis-projection".into()],
            status: ModuleStatus::Available,
            commands: vec![],
            object_kinds: vec!["file".into(), "node".into(), "ref".into()],
            lenses: vec!["Content".into(), "Projection".into(), "Context".into()],
            actions: vec!["search".into(), "pack".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-mcp".into(),
            name: "Physis MCP".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-agents".into(),
            capabilities: vec![
                "MCP server".into(),
                "resource templates".into(),
                "tool dispatch".into(),
            ],
            dependencies: vec![
                "physis-runtime".into(),
                "physis-query".into(),
                "physis-search".into(),
            ],
            status: ModuleStatus::Experimental,
            commands: vec!["physis serve".into()],
            object_kinds: vec!["resource".into(), "tool".into()],
            lenses: vec!["Resources".into(), "Tools".into()],
            actions: vec!["serve".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-config".into(),
            name: "Physis Config".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-world".into(),
            capabilities: vec![
                "runtime config".into(),
                "env var mapping".into(),
                "dirty save".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Available,
            commands: vec![],
            object_kinds: vec!["config".into(), "setting".into()],
            lenses: vec!["Table".into(), "Raw".into()],
            actions: vec!["edit".into(), "save".into(), "reload".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-ontology".into(),
            name: "Physis Ontology".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-projection".into(),
            capabilities: vec![
                "schema".into(),
                "entity defs".into(),
                "relation defs".into(),
                "bounded lookup".into(),
                "bounded filter".into(),
                "bounded search".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Available,
            commands: vec![],
            object_kinds: vec!["schema".into(), "entity".into(), "relation".into()],
            lenses: vec!["Overview".into(), "Graph".into()],
            actions: vec![
                "get".into(),
                "find".into(),
                "filter".into(),
                "related".into(),
                "search".into(),
            ],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-editor".into(),
            name: "Physis Editor".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-runtime".into(),
            capabilities: vec![
                "staged edits".into(),
                "two-step confirm".into(),
                "stale-write refusal".into(),
                "character cursor".into(),
                "line movement".into(),
            ],
            dependencies: vec!["physis-runtime".into(), "physis-hud-module".into()],
            status: ModuleStatus::Available,
            commands: vec![],
            object_kinds: vec!["buffer".into(), "diff preview".into()],
            lenses: vec!["Editor".into()],
            actions: vec![
                "stage".into(),
                "save".into(),
                "discard".into(),
                "undo".into(),
                "reload".into(),
            ],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-hud-module".into(),
            name: "Physis HUD Module".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-runtime".into(),
            capabilities: vec![
                "module seam".into(),
                "self-contained view".into(),
                "host-generic trait".into(),
            ],
            dependencies: vec!["ratatui".into()],
            status: ModuleStatus::Available,
            commands: vec![],
            object_kinds: vec!["buffer".into(), "diff preview".into()],
            lenses: vec!["HudModule".into()],
            actions: vec![],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-notebook".into(),
            name: "Physis Notebook".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-store".into(),
            capabilities: vec![
                "persistent cells".into(),
                "object references".into(),
                "freeform notes".into(),
                "bounded size".into(),
            ],
            dependencies: vec!["physis-store".into()],
            status: ModuleStatus::Available,
            commands: vec![],
            object_kinds: vec!["cell".into()],
            lenses: vec!["Notebook".into()],
            actions: vec!["pin".into(), "unpin".into(), "note".into(), "remove".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-paper".into(),
            name: "Physis Living Paper".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "raw ink strokes".into(),
                "local glyph recognition".into(),
                "deterministic arithmetic review".into(),
                "annotated corrections".into(),
                "local OCR bridge (external engine)".into(),
                "opt-in online research with attribution".into(),
                "persistent pages".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Available,
            commands: vec!["physis-paper demo".into(), "physis-paper recognize".into()],
            object_kinds: vec![
                "page".into(),
                "stroke".into(),
                "annotation".into(),
                "claim".into(),
            ],
            lenses: vec!["Paper".into()],
            actions: vec![
                "recognize".into(),
                "ocr".into(),
                "research".into(),
                "claim".into(),
                "save".into(),
                "reload".into(),
            ],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-field".into(),
            name: "Physis Semantic Field".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-reasoning".into(),
            capabilities: vec![
                "sparse activation".into(),
                "structural mapping".into(),
                "reversible inhibition".into(),
                "incremental deltas".into(),
                "candidate inferences".into(),
            ],
            dependencies: vec!["physis-kernel".into(), "physis-projection".into()],
            status: ModuleStatus::Available,
            commands: vec![
                "physis-field cap".into(),
                "physis-field map".into(),
                "physis-field two-stream".into(),
                "physis-field bench".into(),
            ],
            object_kinds: vec![
                "concept".into(),
                "assertion".into(),
                "activation".into(),
                "mapping".into(),
            ],
            lenses: vec!["Field".into()],
            actions: vec![
                "activate".into(),
                "inhibit".into(),
                "release".into(),
                "map".into(),
            ],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-registry".into(),
            name: "Physis Registry".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-world".into(),
            capabilities: vec![
                "module descriptors".into(),
                "adapter discovery".into(),
                "status roll".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Available,
            commands: vec!["physis modules".into()],
            object_kinds: vec!["module".into(), "adapter".into()],
            lenses: vec!["Modules".into(), "Adapters".into()],
            actions: vec!["inspect".into(), "invoke".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-interview".into(),
            name: "Physis Interview".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-projection".into(),
            capabilities: vec![
                "technical-primitive corpus".into(),
                "ranking".into(),
                "composition".into(),
            ],
            dependencies: vec![
                "physis-kernel".into(),
                "physis-query".into(),
                "physis-projection".into(),
                "physis-search".into(),
            ],
            status: ModuleStatus::Research,
            commands: vec![],
            object_kinds: vec!["primitive".into(), "corpus".into()],
            lenses: vec!["Content".into(), "Corpus".into()],
            actions: vec!["find".into(), "compose".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-exec".into(),
            name: "Physis Exec".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-connectors".into(),
            capabilities: vec![
                "capability routing".into(),
                "execution plans".into(),
                "mirrord session adapter".into(),
                "world ActionReceipt".into(),
            ],
            dependencies: vec!["physis-kernel".into(), "physis-store".into()],
            status: ModuleStatus::Experimental,
            commands: vec!["physis exec".into()],
            object_kinds: vec!["executor".into(), "route-plan".into(), "receipt".into()],
            lenses: vec!["Capabilities".into(), "Route".into()],
            actions: vec!["plan".into(), "run".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-connectors".into(),
            name: "Physis Connectors".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-connectors".into(),
            capabilities: vec![
                "external system connectors".into(),
                "JSONL asset discovery".into(),
            ],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Experimental,
            commands: vec![],
            object_kinds: vec![],
            lenses: vec![],
            actions: vec![],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-control".into(),
            name: "Physis Control".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-runtime".into(),
            capabilities: vec!["read-only fleet projection".into(), "HUD tab".into()],
            dependencies: vec!["physis-kernel".into(), "physis-runtime".into()],
            status: ModuleStatus::Experimental,
            commands: vec!["physis control".into()],
            object_kinds: vec!["module".into(), "object".into()],
            lenses: vec!["Control".into()],
            actions: vec!["inspect".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-hud".into(),
            name: "Physis HUD".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-ui".into(),
            capabilities: vec![
                "TUI dashboard".into(),
                "snapshot mode".into(),
                "magic textbox".into(),
            ],
            dependencies: vec!["physis-runtime".into()],
            status: ModuleStatus::Experimental,
            commands: vec!["physis-hud".into()],
            object_kinds: vec!["module".into(), "object".into()],
            lenses: vec!["Modules".into(), "Objects".into(), "Search".into()],
            actions: vec!["navigate".into(), "run".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-cli".into(),
            name: "Physis CLI".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-ui".into(),
            capabilities: vec![
                "observe".into(),
                "query".into(),
                "context".into(),
                "diff".into(),
                "architecture".into(),
                "modules".into(),
            ],
            dependencies: vec!["physis-runtime".into(), "physis-registry".into()],
            status: ModuleStatus::Available,
            commands: vec![
                "physis observe".into(),
                "physis query".into(),
                "physis context".into(),
                "physis diff".into(),
                "physis architecture".into(),
                "physis modules".into(),
            ],
            object_kinds: vec!["file".into(), "entity".into(), "module".into()],
            lenses: vec!["Overview".into(), "Graph".into()],
            actions: vec!["inspect".into(), "search".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-platform".into(),
            name: "Platform sandbox catalog".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-applications".into(),
            capabilities: vec!["tenant-scoped catalog".into(), "role permissions".into()],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Experimental,
            commands: vec![],
            object_kinds: vec![],
            lenses: vec![],
            actions: vec![],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-platform-connectors".into(),
            name: "Platform sandbox connectors".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-connectors".into(),
            capabilities: vec!["JSONL asset discovery".into()],
            dependencies: vec!["physis-kernel".into(), "physis-platform".into()],
            status: ModuleStatus::Experimental,
            commands: vec![],
            object_kinds: vec![],
            lenses: vec![],
            actions: vec![],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-fleet".into(),
            name: "Physis Fleet".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-fleet".into(),
            capabilities: vec!["fleet/deployment ops".into(), "multi-host git sync".into()],
            dependencies: vec!["physis-kernel".into()],
            status: ModuleStatus::Experimental,
            commands: vec!["physis fleet".into()],
            // aion-nodes.json describes peers to probe; it never emits `host:` or
            // `deployment:` entities, so neither kind is declared here.
            object_kinds: vec![],
            lenses: vec!["Fleet".into()],
            actions: vec!["sync".into(), "deploy".into()],
            quarry: None,
            commit: None,
        },
        ModuleDescriptor {
            id: "physis-platform-server".into(),
            name: "Standalone platform sandbox HTTP server".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-ui".into(),
            capabilities: vec!["single-key tenant-scoped HTTP catalog".into()],
            dependencies: vec![
                "physis-kernel".into(),
                "physis-platform".into(),
                "physis-platform-connectors".into(),
                "physis-config".into(),
            ],
            status: ModuleStatus::Experimental,
            commands: vec!["physis-platform-server".into()],
            object_kinds: vec![],
            lenses: vec![],
            actions: vec![],
            quarry: None,
            commit: None,
        },
    ]
}

/// Discover workspace crates not yet self-registered and emit placeholder
/// descriptors so the HUD registry never silently hides an installed module.
fn discover_workspace_placeholders() -> Vec<ModuleDescriptor> {
    // Placeholder discovery: the Cargo workspace is enumerated at build time,
    // but physis-next's workspace members are known to the build here. Missing
    // crates (from the ledger) appear as BLOCKED placeholders so they are
    // visible rather than silently invisible.
    let known = registered_descriptors();
    let known_ids: Vec<&str> = known.iter().map(|d| d.id.as_str()).collect();

    // Ledger-declared quarry-only modules that are installed-but-not-linked.
    let placeholders = [
        (
            "physis-embeddings",
            "Neural embeddings registry + backends",
            "physis-neural",
            ModuleStatus::Research,
            "https://github.com/ilPez00/physis-core",
        ),
        (
            "physis-wiki",
            "Wiki generation + UberWiki bridge",
            "physis-world",
            ModuleStatus::Experimental,
            "https://github.com/ilPez00/physis-pro",
        ),
        (
            "physis-applications",
            "Vertical applications",
            "physis-applications",
            ModuleStatus::Experimental,
            "https://github.com/ilPez00/physis-global",
        ),
        (
            "physis-connectors",
            "External system connectors",
            "physis-connectors",
            ModuleStatus::Experimental,
            "https://github.com/ilPez00/physis_wow",
        ),
        (
            "physis-fleet",
            "Fleet/deployment ops",
            "physis-fleet",
            ModuleStatus::Experimental,
            "https://github.com/ilPez00/physis_wow",
        ),
    ];

    placeholders
        .into_iter()
        .filter(|(id, _, _, _, _)| !known_ids.contains(id))
        .map(|(id, cap, cat, status, quarry)| ModuleDescriptor {
            id: id.into(),
            name: id.to_string(),
            version: "0.0.0-uninstalled".into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: cat.into(),
            capabilities: vec![cap.into()],
            dependencies: vec![],
            status,
            commands: vec![],
            object_kinds: vec![],
            lenses: vec![],
            actions: vec![],
            quarry: Some(quarry.into()),
            commit: None,
        })
        .collect()
}

/// Public API used by Runtime + CLI.
pub fn registry() -> &'static ModuleRegistry {
    ModuleRegistry::get()
}

/// Stage P16 — external model/harness adapters (JEV / Hermes / OpenCode).
/// Table is the single source of truth: (adapter id, binary on PATH,
/// comma-separated capabilities). Consumed by `harness_adapters()` (registry
/// rows) and `adapter_bin()` (delegation target resolution).
pub const HARNESSES: &[(&str, &str, &str)] = &[
    ("jev-review", "jev_review", "scalar-feedback,review-loop"),
    ("hermes", "hermes", "orchestration,memory,skills"),
    ("opencode", "opencode", "coding,refactor,build-agent"),
    // commandcode --help v1.88.1: -p, --plan, --max-turns; CLI, not HTTP.
    ("commandcode", "commandcode", "coding,delegate,headless"),
    // Remote adapter: submits the exact packet over ssh to the agent box.
    // The target and work dir are registry constants, never task text.
    (REMOTE_AGENT_ID, "ssh", "coding,remote,build-agent"),
];

/// Operator's remote agent box: a bounded ssh hop, fixed here so a
/// task/packet can never name a host. `pansa` resolves through the
/// user's ssh config (BatchMode, no prompts).
pub const REMOTE_AGENT_ID: &str = "pansa-hermes";
pub const REMOTE_AGENT_TARGET: &str = "pansa";
pub const REMOTE_AGENT_DIR: &str = "/home/gio/dev/physis-agent-box";

/// True for registry ids whose submission goes over ssh rather than a
/// local PATH binary. Callers must keep the local authority chain intact.
pub fn is_remote_adapter(id: &str) -> bool {
    id == REMOTE_AGENT_ID
}

/// `(ssh target, remote working dir)` for a registered remote adapter.
pub fn remote_agent_spec(id: &str) -> Option<(&'static str, &'static str)> {
    if is_remote_adapter(id) {
        Some((REMOTE_AGENT_TARGET, REMOTE_AGENT_DIR))
    } else {
        None
    }
}

/// Resolve an adapter id to its binary name; `None` when the id is not a
/// registered harness. This is the contract `physis agent delegate` uses to
/// decide what to spawn — callers cannot invent binaries.
pub fn adapter_bin(id: &str) -> Option<&'static str> {
    HARNESSES
        .iter()
        .find(|(i, _, _)| *i == id)
        .map(|(_, b, _)| *b)
}

/// Registered adapter ids (for error messages / discovery).
pub fn adapter_ids() -> Vec<&'static str> {
    HARNESSES.iter().map(|(i, _, _)| *i).collect()
}

/// F7 seam: one row per harness — (id, binary, PATH-probed availability,
/// capabilities). The router's expensive leg must select from these rows, so
/// routing decisions are grounded in what is actually installed.
pub fn available_adapters() -> Vec<(&'static str, &'static str, bool, Vec<&'static str>)> {
    HARNESSES
        .iter()
        .map(|(id, bin, caps)| (*id, *bin, command_exists(bin), caps.split(',').collect()))
        .collect()
}

/// Discovered by PATH presence (not embedded models); status reflects whether
/// the binary is actually installed so the Modules view shows a real health
/// row instead of a lie. `commands` mirror the CLI invocations physis-next
/// would delegate to; `category` "physis-connectors" links them to the
/// connector quarry (F7 FrankenLLM router consumes this surface).
fn harness_adapters() -> Vec<ModuleDescriptor> {
    let now = env!("CARGO_PKG_VERSION");
    HARNESSES
        .iter()
        .map(|(id, bin, caps)| ModuleDescriptor {
            id: format!("adapter:{id}"),
            name: format!("{} (harness)", id),
            version: now.into(),
            repository: "https://github.com/ilPez00/physis-next".into(),
            category: "physis-connectors".into(),
            capabilities: caps.split(',').map(String::from).collect(),
            dependencies: vec!["physis-agent".into()],
            status: if command_exists(bin) {
                ModuleStatus::Available
            } else {
                ModuleStatus::Degraded
            },
            commands: vec![format!("physis agent delegate {id}")],
            object_kinds: vec!["adapter".into()],
            lenses: vec!["Health".into()],
            actions: vec!["invoke".into(), "delegate".into()],
            quarry: Some(bin.to_string()),
            commit: Some(now.into()),
        })
        .collect()
}

/// Cheap PATH lookup — same semantics as `shutil.which` without a dep.
fn command_exists(bin: &str) -> bool {
    physis_config::env::system()
        .get_raw("PATH")
        .map(|p| std::env::split_paths(&p).any(|dir| dir.join(bin).exists()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn platform_modules_are_experimental_and_not_quarry_placeholders() {
        let registry = ModuleRegistry::discover();
        for id in [
            "physis-platform",
            "physis-platform-connectors",
            "physis-platform-server",
        ] {
            let module = registry
                .module(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(module.version, env!("CARGO_PKG_VERSION"), "{id}");
            assert_eq!(module.status, ModuleStatus::Experimental, "{id}");
            assert!(
                module.quarry.is_none(),
                "{id} must describe the local package"
            );
            assert!(
                module.actions.is_empty(),
                "{id} must not expose core actions"
            );
        }
    }
    #[test]
    fn registers_harness_adapters() {
        let reg = ModuleRegistry::get();
        assert!(
            reg.module("adapter:hermes").is_some(),
            "hermes adapter should be registered"
        );
        assert!(reg.module("adapter:opencode").is_some());
        assert!(reg.module("adapter:commandcode").is_some());
        assert!(reg.module("adapter:jev-review").is_some());
        assert!(reg.module(&format!("adapter:{REMOTE_AGENT_ID}")).is_some());
        // Each adapter carries a delegation command + connector category.
        for id in ["adapter:hermes", "adapter:opencode", "adapter:jev-review"] {
            let m = reg.module(id).expect("registered");
            assert_eq!(m.category, "physis-connectors");
            assert!(
                m.commands.iter().any(|c| c.contains("delegate")),
                "{id} must expose a delegation command"
            );
        }
    }
    /// The descriptor must not advertise an ID kind nothing emits. The
    /// ontology gate caught this once (2026-11-21); this keeps the local suite
    /// from needing that gate to notice a regression.
    #[test]
    fn descriptors_declare_no_unemitted_argumentation_or_fleet_kinds() {
        let registry = ModuleRegistry::discover();
        for (id, banned) in [
            ("physis-argumentation", ["theory", "argument"]),
            ("physis-fleet", ["host", "deployment"]),
        ] {
            let module = registry
                .module(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            for kind in banned {
                assert!(
                    !module.object_kinds.iter().any(|k| k == kind),
                    "{id} declares `{kind}`, which no producer emits"
                );
            }
        }
    }

    #[test]
    fn adapter_bin_resolves_only_known_ids() {
        assert_eq!(adapter_bin("hermes"), Some("hermes"));
        assert_eq!(adapter_bin("opencode"), Some("opencode"));
        assert_eq!(adapter_bin("commandcode"), Some("commandcode"));
        assert_eq!(adapter_bin("jev-review"), Some("jev_review"));
        assert_eq!(adapter_bin(REMOTE_AGENT_ID), Some("ssh"));
        assert_eq!(adapter_bin("nope"), None);
        assert_eq!(adapter_ids().len(), 5);
        assert!(is_remote_adapter(REMOTE_AGENT_ID));
        assert!(!is_remote_adapter("hermes"));
        assert_eq!(
            remote_agent_spec(REMOTE_AGENT_ID),
            Some((REMOTE_AGENT_TARGET, REMOTE_AGENT_DIR))
        );
        assert_eq!(remote_agent_spec("hermes"), None);
    }
    #[test]
    fn available_adapters_shape_is_complete() {
        let rows = available_adapters();
        assert_eq!(rows.len(), 5);
        for (id, bin, _ok, caps) in &rows {
            assert!(!bin.is_empty());
            assert!(
                !caps.is_empty(),
                "{id} must carry capabilities for the router"
            );
            assert_eq!(adapter_bin(id), Some(*bin));
        }
    }
    #[test]
    fn command_exists_matches_real_binary() {
        // `git` is on the dev PATH; a nonsense name is not.
        assert!(command_exists("git"));
        assert!(!command_exists("definitely-not-a-physis-binary-xyz"));
    }
    #[test]
    fn every_workspace_crate_is_registered_or_placeholder() {
        let reg = ModuleRegistry::get();
        let crates_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("crates");
        for entry in std::fs::read_dir(&crates_dir).expect("crates/ must exist") {
            let entry = entry.unwrap();
            if !entry.path().is_dir() {
                continue;
            }
            let name = entry.file_name();
            let crate_name = name.to_string_lossy();
            if crate_name.starts_with('.') {
                continue;
            }
            if crate_name == "physis-license" {
                continue;
            }
            assert!(
                reg.module(&crate_name).is_some(),
                "workspace crate `{crate_name}` missing from registry at {crates_dir:?}"
            );
        }
    }
}
