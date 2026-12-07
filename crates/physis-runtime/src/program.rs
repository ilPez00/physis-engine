use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use anyhow::{bail, Context, Result};
use physis_cognition::{CogPrimitive, Implementation, PortKind, Program};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Runtime;

pub const IR_SCHEMA: &str = "physis.program/v1";
pub const COMPILER_VERSION: &str = "2";
pub const MAX_STEPS: usize = 64;
pub const MAX_IR_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgramArtifact {
    pub ir_schema: String,
    pub compiler: CompilerInfo,
    pub source: SourceInfo,
    pub program: Program,
    pub primitive_definitions: BTreeMap<String, CogPrimitive>,
    pub world_binding: Option<WorldBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompilerInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceInfo {
    pub instruction: String,
    pub assumptions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldBinding {
    pub root: String,
    pub revision: Option<String>,
    pub observations_sha256: String,
    pub source_files_sha256: String,
    pub dependencies: Vec<String>,
}

impl ProgramArtifact {
    pub fn compile(instruction: &str, rt: &Runtime) -> Result<Self> {
        if instruction.len() > MAX_IR_BYTES {
            bail!("instruction exceeds {MAX_IR_BYTES} byte limit");
        }
        let known: Vec<String> = rt.list_primitives().into_iter().map(|p| p.id).collect();
        let program = physis_cognition::compile(instruction, &known);
        if program.steps.is_empty() || program.steps.len() > MAX_STEPS {
            bail!("program must contain 1..={MAX_STEPS} steps");
        }
        let mut definitions = BTreeMap::new();
        let mut graph = false;
        for step in &program.steps {
            if !step.resolved {
                bail!(
                    "UNKNOWN/unsupported: {}",
                    step.gap.as_deref().unwrap_or("unresolved step")
                );
            }
            let def = rt
                .primitive(&step.primitive_id)
                .with_context(|| format!("unresolved primitive `{}`", step.primitive_id))?;
            validate_policy(&def)?;
            graph |= def.implementation.is_graph();
            definitions.insert(def.id.clone(), def);
        }
        let dependencies = dependencies(&program, &definitions);
        let artifact = Self {
            ir_schema: IR_SCHEMA.into(),
            compiler: CompilerInfo {
                name: "physis_cognition::compile".into(),
                version: COMPILER_VERSION.into(),
            },
            source: SourceInfo {
                instruction: instruction.into(),
                assumptions: program.assumptions.clone(),
            },
            program,
            primitive_definitions: definitions,
            world_binding: if graph {
                Some(world_binding(rt, &dependencies)?)
            } else {
                None
            },
        };
        artifact.validate(rt, rt.tree.to_str().unwrap_or("."))?;
        Ok(artifact)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_IR_BYTES {
            bail!("IR exceeds {MAX_IR_BYTES} byte limit");
        }
        serde_json::from_slice(bytes).context("invalid program IR JSON")
    }

    pub fn to_json(&self) -> Result<String> {
        let json = serde_json::to_string_pretty(self)?;
        if json.len() > MAX_IR_BYTES {
            bail!("compiled IR exceeds {MAX_IR_BYTES} byte limit");
        }
        Ok(json)
    }

    /// Validate all steps and authority before executing any step.
    pub fn validate(&self, rt: &Runtime, current_root: &str) -> Result<()> {
        if self.ir_schema != IR_SCHEMA {
            bail!("unsupported IR schema `{}`", self.ir_schema);
        }
        if self.compiler.name != "physis_cognition::compile"
            || self.compiler.version != COMPILER_VERSION
        {
            bail!("compiler/analyzer version mismatch");
        }
        if self.program.source != self.source.instruction {
            bail!("source and program instruction differ");
        }
        if self.program.steps.is_empty() || self.program.steps.len() > MAX_STEPS {
            bail!("invalid step count");
        }
        if self
            .program
            .steps
            .iter()
            .any(|s| !s.resolved || s.gap.as_deref().is_some_and(|g| !g.is_empty()))
        {
            bail!("program contains unresolved steps");
        }
        let used: BTreeSet<_> = self
            .program
            .steps
            .iter()
            .map(|s| s.primitive_id.as_str())
            .collect();
        if used.len() != self.primitive_definitions.len()
            || used
                .iter()
                .any(|id| !self.primitive_definitions.contains_key(*id))
        {
            bail!("primitive definition set does not match program");
        }
        let mut needs_world = false;
        for step in &self.program.steps {
            let id = &step.primitive_id;
            let stored = &self.primitive_definitions[id];
            let current = rt
                .primitive(id)
                .with_context(|| format!("primitive `{id}` no longer exists"))?;
            if *stored != current {
                bail!("primitive definition drift: `{id}`");
            }
            validate_policy(stored)?;
            validate_args(step, stored)?;
            needs_world |= stored.implementation.is_graph();
            for port in &stored.inputs {
                if matches!(port.kind, PortKind::Symbol | PortKind::Entity) {
                    let value = &step.args[&port.name];
                    if !rt.snap.entities.contains_key(value) {
                        bail!("missing or ambiguous canonical target `{value}`");
                    }
                }
            }
        }
        if needs_world {
            let binding = self
                .world_binding
                .as_ref()
                .context("graph program lacks world binding")?;
            let root = std::fs::canonicalize(current_root).unwrap_or_else(|_| current_root.into());
            if binding.root != root.to_string_lossy() {
                bail!("world root changed");
            }
            if binding.observations_sha256 != observation_hash(rt)? {
                bail!("world observations changed; recompile required");
            }
            if binding.source_files_sha256 != source_hash(rt)? {
                bail!("source contents changed or incomplete; recompile required");
            }
            let dependencies = dependencies(&self.program, &self.primitive_definitions);
            if binding.dependencies != dependencies {
                bail!("world dependency set changed");
            }
        } else if self.world_binding.is_some() {
            bail!("pure program must not carry a world binding");
        }
        Ok(())
    }

    pub fn execute(
        &self,
        rt: &Runtime,
        current_root: &str,
    ) -> Result<Vec<physis_cognition::PrimitiveOutcome>> {
        self.validate(rt, current_root)?;
        let view = crate::primitives::SnapshotGraphView::new(&rt.snap);
        Ok(self
            .program
            .steps
            .iter()
            .map(|step| {
                let definition = &self.primitive_definitions[&step.primitive_id];
                crate::primitives::execute(definition, &step.args, &view, None)
            })
            .collect())
    }
}

fn validate_policy(def: &CogPrimitive) -> Result<()> {
    let allowed = match &def.implementation {
        Implementation::Pure { func } => matches!(func.as_str(), "calc" | "convert" | "date_diff"),
        Implementation::GraphReverse { .. } | Implementation::GraphForward { .. } => true,
        Implementation::GraphQuery { verb } => matches!(
            verb.as_str(),
            "related_tests"
                | "tests"
                | "depends_on"
                | "depends"
                | "used_by"
                | "search"
                | "edges_with"
        ),
        Implementation::Cascade | Implementation::Action | Implementation::Terminal => false,
    };
    if !allowed {
        bail!(
            "primitive `{}` is outside read-only compiler policy",
            def.id
        );
    }
    Ok(())
}

fn dependencies(program: &Program, definitions: &BTreeMap<String, CogPrimitive>) -> Vec<String> {
    program
        .steps
        .iter()
        .flat_map(|step| {
            let Some(definition) = definitions.get(&step.primitive_id) else {
                return Vec::new();
            };
            definition
                .inputs
                .iter()
                .filter(|port| matches!(port.kind, PortKind::Symbol | PortKind::Entity))
                .filter_map(|port| step.args.get(&port.name).cloned())
                .collect()
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn validate_args(step: &physis_cognition::PrimitiveInvocation, def: &CogPrimitive) -> Result<()> {
    let required: BTreeSet<_> = def.inputs.iter().map(|p| p.name.as_str()).collect();
    let supplied: BTreeSet<_> = step.args.keys().map(String::as_str).collect();
    if required != supplied {
        bail!("primitive `{}` argument names do not match ports", def.id);
    }
    for port in &def.inputs {
        let value = &step.args[&port.name];
        let valid = match port.kind {
            PortKind::Symbol => value.starts_with("symbol:") && value.len() > 7,
            PortKind::Entity => value.contains(':') && !value.is_empty(),
            PortKind::Text => !value.is_empty(),
            PortKind::Options => value.split(',').all(|v| !v.trim().is_empty()),
            PortKind::Delta => value.starts_with("delta:"),
            PortKind::Bool => matches!(value.as_str(), "true" | "false"),
        };
        if !valid {
            bail!("invalid {:?} value for `{}`", port.kind, port.name);
        }
    }
    Ok(())
}

fn world_binding(rt: &Runtime, dependencies: &[String]) -> Result<WorldBinding> {
    let root = rt.tree.canonicalize().unwrap_or_else(|_| rt.tree.clone());
    Ok(WorldBinding {
        root: root.to_string_lossy().into_owned(),
        revision: rt.snap.revision.clone(),
        observations_sha256: observation_hash(rt)?,
        source_files_sha256: source_hash(rt)?,
        dependencies: dependencies.to_vec(),
    })
}

fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn observation_hash(rt: &Runtime) -> Result<String> {
    let bytes = serde_json::to_vec(&(
        IR_SCHEMA,
        COMPILER_VERSION,
        rt.tree.to_string_lossy(),
        &rt.snap.observations,
    ))?;
    Ok(sha256(&bytes))
}

fn source_hash(rt: &Runtime) -> Result<String> {
    let mut manifest = BTreeMap::new();
    let root = rt.tree.canonicalize().unwrap_or_else(|_| rt.tree.clone());
    for subject in rt.snap.entities.keys().filter(|id| id.starts_with("file:")) {
        let rel = subject.strip_prefix("file:").unwrap_or_default();
        let rel_path = std::path::Path::new(rel);
        if rel_path.components().any(|component| {
            matches!(
                component,
                std::path::Component::Prefix(_)
                    | std::path::Component::RootDir
                    | std::path::Component::ParentDir
            )
        }) {
            bail!("unsafe source path `{subject}`");
        }
        let Some(obs) = rt
            .snap
            .observations
            .iter()
            .rev()
            .find(|o| o.source.0 == "fs" && o.subject == *subject)
        else {
            // History creates file entities too; an absent historical path is
            // not current source. Any live/code-derived unsupported file refuses.
            let evidence = &rt.snap.entities[subject].evidence;
            let history_prefix = format!("rel|CHANGED_IN|{rel}|");
            let history_only = !evidence.is_empty()
                && evidence.iter().all(|seq| {
                    rt.snap
                        .observations
                        .iter()
                        .find(|o| o.seq == *seq)
                        .is_some_and(|o| {
                            o.source.0 == "rust"
                                && o.produced_by.as_deref() == Some("scan_git")
                                && o.subject.starts_with(&history_prefix)
                        })
                });
            if history_only
                && matches!(std::fs::symlink_metadata(root.join(rel_path)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound)
            {
                continue;
            }
            bail!("source coverage incomplete for `{subject}` (missing filesystem observation)");
        };
        let observed_fingerprint = obs
            .body
            .split_whitespace()
            .find(|token| token.starts_with("fnv:"))
            .context("source coverage incomplete: missing scanner fingerprint")?;
        let path = root.join(rel_path);
        let metadata = std::fs::symlink_metadata(&path)
            .with_context(|| format!("cannot verify source `{subject}`"))?;
        if !metadata.file_type().is_file() {
            bail!("source coverage incomplete for `{subject}` (not a regular file)");
        }
        let canonical = path
            .canonicalize()
            .with_context(|| format!("cannot resolve source `{subject}`"))?;
        if !canonical.starts_with(&root) {
            bail!("source path escapes root: `{subject}`");
        }
        let file = std::fs::File::open(&canonical)
            .with_context(|| format!("cannot open source `{subject}`"))?;
        let mut bytes = Vec::new();
        file.take(200_001).read_to_end(&mut bytes)?;
        if bytes.len() > 200_000 {
            bail!("source coverage incomplete for `{subject}` (file cap)");
        }
        if physis_discover::content_fingerprint(&bytes) != observed_fingerprint {
            bail!("source changed since observation for `{subject}`; observe and recompile");
        }
        manifest.insert(subject.clone(), sha256(&bytes));
    }
    Ok(sha256(&serde_json::to_vec(&manifest)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn root() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("physis-program-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("src")).unwrap();
        std::fs::write(p.join("src/lib.rs"), "pub fn caller() {}\n").unwrap();
        p
    }

    #[test]
    fn calculation_compiles_and_replays_without_world_binding() {
        let path = root();
        let rt = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        let artifact = ProgramArtifact::compile("calc 1 + 2", &rt).unwrap();
        assert!(artifact.world_binding.is_none());
        artifact.validate(&rt, path.to_str().unwrap()).unwrap();
        assert_eq!(
            artifact.execute(&rt, path.to_str().unwrap()).unwrap().len(),
            1
        );
    }

    #[test]
    fn graph_target_replay_binds_observations_and_source_bytes() {
        let path = root();
        let rt = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        let target = rt
            .snap
            .entities
            .keys()
            .find(|id| id.starts_with("symbol:"))
            .unwrap()
            .clone();
        let artifact = ProgramArtifact::compile(&format!("callers {target}"), &rt).unwrap();
        artifact.validate(&rt, path.to_str().unwrap()).unwrap();
        std::fs::write(path.join("src/lib.rs"), "pub fn changed() {}\n").unwrap();
        let changed = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        assert!(artifact.validate(&changed, path.to_str().unwrap()).is_err());

        let fresh_target = changed
            .snap
            .entities
            .keys()
            .find(|id| id.starts_with("symbol:"))
            .unwrap()
            .clone();
        let artifact =
            ProgramArtifact::compile(&format!("callers {fresh_target}"), &changed).unwrap();
        std::fs::remove_file(path.join("src/lib.rs")).unwrap();
        let deleted = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        assert!(artifact.validate(&deleted, path.to_str().unwrap()).is_err());
    }

    #[test]
    fn same_size_source_edit_after_observe_rejects_compile_and_replay() {
        let path = root();
        let rt = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        let artifact = ProgramArtifact::compile("callers symbol:src/lib.rs::caller", &rt).unwrap();
        std::fs::write(path.join("src/lib.rs"), "pub fn callee() {}\n").unwrap();

        let compile_error =
            ProgramArtifact::compile("callers symbol:src/lib.rs::caller", &rt).unwrap_err();
        assert!(compile_error
            .to_string()
            .contains("source changed since observation"));
        let execute_error = artifact.execute(&rt, path.to_str().unwrap()).unwrap_err();
        assert!(execute_error
            .to_string()
            .contains("source changed since observation"));
    }

    #[test]
    fn history_only_absent_file_is_not_current_source() {
        let path = root();
        let rt = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        physis_store::append_observation(
            &rt.paths,
            physis_kernel::Observation::new("rust", "rel|CHANGED_IN|historical.rs|abcdef")
                .by("scan_git"),
        )
        .unwrap();
        let rt = Runtime::load(&path).unwrap();
        assert!(rt.snap.entities.contains_key("file:historical.rs"));
        let artifact = ProgramArtifact::compile("callers symbol:src/lib.rs::caller", &rt).unwrap();
        artifact.validate(&rt, path.to_str().unwrap()).unwrap();
        std::fs::write(path.join("historical.rs"), "pub fn restored() {}\n").unwrap();
        assert!(artifact
            .execute(&rt, path.to_str().unwrap())
            .unwrap_err()
            .to_string()
            .contains("source coverage incomplete"));
    }

    #[test]
    fn history_does_not_substitute_for_live_file_observation() {
        let path = root();
        let rt = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        physis_store::append_observation(
            &rt.paths,
            physis_kernel::Observation::new("rust", "rel|CHANGED_IN|unobserved.rs|abcdef")
                .by("scan_git"),
        )
        .unwrap();
        std::fs::write(path.join("unobserved.rs"), "pub fn unobserved() {}\n").unwrap();
        let rt = Runtime::load(&path).unwrap();
        assert!(
            ProgramArtifact::compile("callers symbol:src/lib.rs::caller", &rt)
                .unwrap_err()
                .to_string()
                .contains("source coverage incomplete")
        );
    }

    #[test]
    fn missing_live_definition_observation_is_not_skipped_as_history() {
        let path = root();
        let rt = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        physis_store::append_observation(
            &rt.paths,
            physis_kernel::Observation::new("rust", "unobserved.rs#1:fn unobserved")
                .by("scan_rust"),
        )
        .unwrap();
        let rt = Runtime::load(&path).unwrap();
        assert!(
            ProgramArtifact::compile("callers symbol:src/lib.rs::caller", &rt)
                .unwrap_err()
                .to_string()
                .contains("source coverage incomplete")
        );
    }

    #[test]
    fn restored_file_is_included_in_source_manifest() {
        let path = root();
        let cfg = physis_discover::DiscoverConfig::default();
        let (first, _) = Runtime::observe(&path, &cfg).unwrap();
        std::fs::remove_file(path.join("src/lib.rs")).unwrap();
        let _ = Runtime::observe(&path, &cfg).unwrap();
        std::fs::write(path.join("src/lib.rs"), "pub fn caller() {}\n").unwrap();
        let (restored, _) = Runtime::observe(&path, &cfg).unwrap();
        let target = first
            .snap
            .entities
            .keys()
            .find(|id| id.starts_with("symbol:"))
            .unwrap()
            .clone();
        let artifact = ProgramArtifact::compile(&format!("callers {target}"), &restored).unwrap();
        artifact
            .validate(&restored, path.to_str().unwrap())
            .unwrap();
    }

    #[test]
    fn actions_and_late_invalid_steps_rejected_before_execution() {
        let path = root();
        let rt = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        let mut artifact = ProgramArtifact::compile("calc 1 + 2", &rt).unwrap();
        artifact
            .program
            .steps
            .push(artifact.program.steps[0].clone());
        artifact.program.steps[1].primitive_id = "run".into();
        assert!(artifact.validate(&rt, path.to_str().unwrap()).is_err());
        assert!(artifact.execute(&rt, path.to_str().unwrap()).is_err());

        let mut forged = ProgramArtifact::compile("calc 1 + 2", &rt).unwrap();
        let action = rt.primitive("run").unwrap();
        forged.program.steps[0].primitive_id = "run".into();
        forged.primitive_definitions.clear();
        forged.primitive_definitions.insert("run".into(), action);
        assert!(forged.validate(&rt, path.to_str().unwrap()).is_err());
    }

    #[test]
    fn capped_source_is_not_claimed_as_fresh_and_pure_ir_survives_graph_change() {
        let path = root();
        let rt = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        let pure = ProgramArtifact::compile("calc 1 + 2", &rt).unwrap();
        std::fs::write(path.join("large.rs"), vec![b'x'; 200_001]).unwrap();
        let changed = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        pure.validate(&changed, path.to_str().unwrap()).unwrap();
        let target = changed
            .snap
            .entities
            .keys()
            .find(|id| id.starts_with("symbol:"))
            .unwrap()
            .clone();
        assert!(ProgramArtifact::compile(&format!("callers {target}"), &changed).is_err());
    }

    #[test]
    fn primitive_definition_tampering_is_rejected() {
        let path = root();
        let mut rt = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        let artifact = ProgramArtifact::compile("calc 1 + 2", &rt).unwrap();
        let mut changed_def = rt.primitive("calc").unwrap();
        changed_def.description.push_str(" changed");
        rt.save_primitive_edit("calc", changed_def, "drift test", "test")
            .unwrap();
        assert!(artifact
            .validate(&rt, path.to_str().unwrap())
            .unwrap_err()
            .to_string()
            .contains("definition drift"));
    }

    #[test]
    fn malformed_or_unresolved_artifact_fails_closed() {
        assert!(ProgramArtifact::from_json(&vec![b' '; MAX_IR_BYTES + 1]).is_err());
        let path = root();
        let rt = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;
        let unknown = ProgramArtifact::compile("cause a b", &rt).unwrap_err();
        assert!(unknown.to_string().starts_with("UNKNOWN/unsupported:"));
        let mut artifact = ProgramArtifact::compile("calc 1 + 2", &rt).unwrap();
        artifact.compiler.version = "1".into();
        assert!(artifact
            .validate(&rt, path.to_str().unwrap())
            .unwrap_err()
            .to_string()
            .contains("compiler/analyzer version mismatch"));
        artifact.compiler.version = COMPILER_VERSION.into();
        artifact.program.steps[0].resolved = false;
        assert!(artifact.validate(&rt, path.to_str().unwrap()).is_err());
        artifact.program.steps[0].resolved = false;
        assert!(artifact.validate(&rt, path.to_str().unwrap()).is_err());
    }

    /// Compiler negative-control campaign (release criterion: the compiler
    /// negative controls are recorded). Every control fails closed:
    ///   - a capability-undeclared action step (the shell-exec surface, the
    ///     `run`/`run_shell` primitive) is refused at compile time, before any
    ///     IR is emitted;
    ///   - a forged action definition inside a stored artifact is refused by
    ///     the read-only compiler policy during `validate`;
    ///   - an unknown intent refuses with the `UNKNOWN/unsupported:` diagnostic;
    ///   - an unresolved step without an explicit gap refuses.
    #[test]
    fn compiler_negative_controls_fail_closed() {
        let path = root();
        let rt = Runtime::observe(&path, &physis_discover::DiscoverConfig::default())
            .unwrap()
            .0;

        // Capability-undeclared action: imperative instructions compile to a
        // `run` step (Implementation::Action); the read-only compiler policy
        // refuses it, so no executable shell step can enter the IR.
        let refused = ProgramArtifact::compile("restart k3s", &rt)
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("primitive `run` is outside read-only compiler policy"),
            "undeclared action must be refused: {refused}"
        );

        // Unknown intent: compile fails closed with the explicit diagnostic.
        let unknown = ProgramArtifact::compile("cause a b", &rt)
            .unwrap_err()
            .to_string();
        assert!(
            unknown.starts_with("UNKNOWN/unsupported:"),
            "unknown intent must fail closed: {unknown}"
        );

        // Forged action definition in a stored artifact: validate refuses.
        let mut forged = ProgramArtifact::compile("calc 1 + 2", &rt).unwrap();
        let action = rt.primitive("run").unwrap();
        forged.program.steps[0].primitive_id = "run".into();
        forged.primitive_definitions.clear();
        forged
            .primitive_definitions
            .insert("run".into(), action.clone());
        let forged_err = forged
            .validate(&rt, path.to_str().unwrap())
            .unwrap_err()
            .to_string();
        assert!(
            forged_err.contains("primitive `run` is outside read-only compiler policy"),
            "forged action must be refused: {forged_err}"
        );

        // Dry-run: the validate gate that dry-run drives refuses before replay.
        let mut dry = ProgramArtifact::compile("calc 1 + 2", &rt).unwrap();
        dry.program.steps[0].primitive_id = "run".into();
        dry.primitive_definitions.clear();
        dry.primitive_definitions.insert("run".into(), action);
        assert!(dry.validate(&rt, path.to_str().unwrap()).is_err());
    }
}
