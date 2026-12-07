//! `physis llm …` — provider status, key/value config, ask, and edit.
//!
//! Split out of `main.rs` so the language surface can change without touching
//! dispatch for the other twenty-odd commands. Everything here is offline by
//! default: without the `llm` feature the ask path reports that no provider is
//! wired rather than reaching for one.

use std::path::PathBuf;

use clap::Subcommand;
use physis_config::env::Env;

use crate::render::emit;

#[derive(Subcommand)]
pub enum LlmCmd {
    /// Show resolved provider + the Intelligence language settings.
    Status {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Set one Intelligence config value, e.g.
    /// `physis llm set lang_backend tiny` / `physis llm set sys1_model bge-small-en-v1.5`.
    Set {
        key: String,
        value: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// One-shot invocation of the language model (requires --features llm).
    /// A prompt of `-` reads the prompt from stdin and prints the bare
    /// reply on stdout — the editor protocol `physis solve --editor`
    /// drives: prompt in, machine-readable output out.
    Ask {
        prompt: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Captured model round-trips: the digest of each prompt and the redacted
    /// reply. Evidence, never a rule — distillation stays an explicit step.
    Trace {
        #[command(subcommand)]
        cmd: TraceCmd,
    },
    /// Open `<root>/.physis/config.json` in $EDITOR for full manual editing.
    Edit {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

#[derive(Subcommand)]
pub enum TraceCmd {
    /// List captured traces (newest last).
    List {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Show one trace: prompt digest, backend, latency, redacted reply, and
    /// the deterministic parse of that reply (re-derived, never stored).
    Show {
        seq: u64,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Fold the whole trace log into the typed operation IR (K1): typed
    /// actors, backends, inputs/outputs and outcomes, with evidence pointers
    /// back to the rows, plus the recurring shapes. No LLM on the path; the
    /// same rows always fold to byte-identical output.
    Decompile {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Compile captured traces into a deterministic, candidate-only operation IR.
    /// Opaque, truncated and failed rows remain diagnostics; incomplete IR is not distillable.
    Ir {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

pub fn cmd_llm_trace(cmd: TraceCmd, json: bool) -> anyhow::Result<()> {
    use physis_runtime::llm_trace;
    match cmd {
        TraceCmd::List { path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path);
            let traces = llm_trace::load_for_root(&root);
            let mut text = format!("LLM TRACES ({})\n", traces.len());
            for t in &traces {
                text.push_str(&format!(
                    "  #{:<3} {} {:<24} {}ms prompt={}B reply={}B {}\n",
                    t.seq,
                    t.outcome,
                    t.backend,
                    t.latency_ms,
                    t.prompt_bytes,
                    t.reply_bytes,
                    t.prompt_digest
                ));
            }
            if traces.is_empty() {
                text.push_str("  (none — ask the model, or use `physis chat` with a rewriter)\n");
            }
            emit(json, &traces, &text);
            Ok(())
        }
        TraceCmd::Decompile { path } => {
            use physis_runtime::llm_decompile;
            let root = std::fs::canonicalize(&path).unwrap_or(path);
            let traces = llm_trace::load_for_root(&root);
            let graph = llm_decompile::fold(&traces);
            let mut text = format!(
                "OPERATION IR: {} steps, {} shapes, digest {}\n",
                graph.steps.len(),
                graph.shapes.len(),
                graph.digest()
            );
            for s in &graph.steps {
                text.push_str(&format!(
                    "  #{:<3} {:<12} {:<22} {:>12} -> {:<12} {}ms\n",
                    s.evidence.seq,
                    match &s.actor {
                        llm_decompile::OpActor::Ask => "ask".to_string(),
                        llm_decompile::OpActor::Chat => "chat".to_string(),
                        llm_decompile::OpActor::Test => "test".to_string(),
                        llm_decompile::OpActor::Other(v) => v.clone(),
                    },
                    format!(
                        "{}{}",
                        s.backend.provider,
                        s.backend
                            .model
                            .as_deref()
                            .map(|m| format!(":{m}"))
                            .unwrap_or_default()
                    ),
                    format!(
                        "prompt {}B",
                        match &s.input {
                            llm_decompile::Io::Prompt { bytes, .. } => *bytes,
                            _ => 0,
                        }
                    ),
                    match &s.output {
                        llm_decompile::Io::Reply {
                            bytes, truncated, ..
                        } => {
                            format!("reply {bytes}B{}", if *truncated { " (cut)" } else { "" })
                        }
                        llm_decompile::Io::Failed => "failed".to_string(),
                        llm_decompile::Io::Prompt { .. } => "prompt".to_string(),
                    },
                    s.latency_ms,
                ));
            }
            for shape in &graph.shapes {
                text.push_str(&format!(
                    "  shape: {:?} on {} x{} (seq {}..={})\n",
                    shape.actor, shape.provider, shape.count, shape.first_seq, shape.last_seq
                ));
            }
            emit(json, &graph, &text);
            Ok(())
        }
        TraceCmd::Ir { path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path);
            let traces = llm_trace::load_for_root(&root);
            let ir = llm_trace::ir::compile_for_root(&root, &traces);
            let text = ir.render();
            emit(json, &ir, &text);
            Ok(())
        }
        TraceCmd::Show { seq, path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path);
            let Some(t) = llm_trace::load_for_root(&root)
                .into_iter()
                .find(|t| t.seq == seq)
            else {
                anyhow::bail!("no trace seq={seq} (physis llm trace list)");
            };
            // Re-parse here: the stored reply is what the model said, and the
            // parse is a pure function of it.
            let parse = match physis_runtime::dialogue::parse_rewrite(&t.reply) {
                Some(rw) => format!(
                    "parsed: intent={} target={} confidence={:.2}",
                    rw.intent, rw.target, rw.confidence
                ),
                None => "parsed: abstain (not one allowlisted intent)".to_string(),
            };
            let text = format!(
                "TRACE #{}\n  at: {}\n  actor: {}\n  backend: {}\n  outcome: {}\n  latency: {}ms\n  prompt: digest={} bytes={}\n  reply: digest={} bytes={}{}\n  {}\n--- reply ---\n{}",
                t.seq,
                t.at,
                t.actor,
                t.backend,
                t.outcome,
                t.latency_ms,
                t.prompt_digest,
                t.prompt_bytes,
                t.reply_digest(),
                t.reply_bytes,
                if t.truncated { " (truncated)" } else { "" },
                parse,
                t.reply
            );
            emit(json, &t, &text);
            Ok(())
        }
    }
}

pub fn llm_allowed_keys_hint() -> String {
    let cfg = physis_config::RuntimeConfig::default();
    cfg.rows()
        .into_iter()
        .map(|(name, kind, _, _)| format!("{name} ({kind:?})"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Render the model role registry (impossibLLM L3): one line per role with
/// its gate verdict and the reason. Selection and refusal read together.
pub fn render_roles(reg: &physis_cognition::ModelRegistry) -> String {
    use physis_cognition::ModelStatus;
    reg.descriptors()
        .iter()
        .map(|d| {
            let status = match d.status {
                ModelStatus::Loaded => "loaded",
                ModelStatus::GateFailed => "gate-failed",
                ModelStatus::Absent => "absent",
            };
            let role = format!("{:?}", d.role).to_lowercase();
            let note = d
                .note
                .as_deref()
                .map(|n| format!(" — {n}"))
                .unwrap_or_default();
            format!("  {role:<8} {:<28} [{status}]{note}", d.id)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn cmd_llm(cmd: LlmCmd, json: bool) -> anyhow::Result<()> {
    match cmd {
        LlmCmd::Status { path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let cfg_path = physis_config::RuntimeConfig::path_for(&root);
            let cfg = physis_config::RuntimeConfig::load(Some(&cfg_path));
            // impossibLLM L3: role verdicts from the runtime's own load. A
            // runtime that cannot load renders the reason, never an empty
            // success.
            let (roles_text, roles_json) = match physis_runtime::Runtime::load(&root) {
                Ok(rt) => (
                    render_roles(rt.model_registry()),
                    serde_json::to_value(rt.model_registry().descriptors())
                        .unwrap_or(serde_json::Value::Null),
                ),
                Err(e) => (
                    format!("  (runtime unavailable: {e})"),
                    serde_json::Value::Null,
                ),
            };
            // The declared catalogue is not a runtime resolution: it is what the
            // host serves, listed separately so `ROLES` above keeps meaning
            // "resolved into this process" (impossibLLM L3).
            let declared = physis_cognition::ModelRegistry::declared_local_stack();
            let declared_text = render_roles(&declared);
            let local_stack_json =
                serde_json::to_value(declared.descriptors()).unwrap_or(serde_json::Value::Null);
            let text = format!(
                "config      {}\nlang_backend   {}\nsys1_backend   {}\nsys1_model     {}\nsys1_device    {}\nsys1_quant     {}\nmodel_path     {}\nescalation     {} (remote: {})\nprovider       {}\nROLES\n{}\nDECLARED LOCAL STACK ({} ollama tags — declared by this host, not probed)\n{}",
                cfg_path.display(),
                cfg.lang_backend,
                cfg.sys1_backend,
                if cfg.sys1_model.is_empty() { "(default)" } else { &cfg.sys1_model },
                cfg.sys1_device,
                cfg.sys1_quant,
                if cfg.model_path.is_empty() { "(default)" } else { &cfg.model_path },
                cfg.escalation,
                cfg.escalation_remote,
                llm_status(&root),
                roles_text,
                declared.descriptors().len(),
                declared_text,
            );
            emit(
                json,
                &serde_json::json!({
                    "config_path": cfg_path,
                    "lang_backend": cfg.lang_backend,
                    "sys1_backend": cfg.sys1_backend,
                    "sys1_model": cfg.sys1_model,
                    "sys1_device": cfg.sys1_device,
                    "sys1_quant": cfg.sys1_quant,
                    "model_path": cfg.model_path,
                    "escalation": cfg.escalation,
                    "escalation_remote": cfg.escalation_remote,
                    "roles": roles_json,
                    "local_stack": local_stack_json,
                }),
                &text,
            );
            Ok(())
        }
        LlmCmd::Set { key, value, path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let cfg_path = physis_config::RuntimeConfig::path_for(&root);
            let mut cfg = physis_config::RuntimeConfig::load(Some(&cfg_path));
            let baseline = cfg.clone();
            cfg.set(&key, &value)
                .map_err(|e| anyhow::anyhow!("{e}\nvalid keys: {}", llm_allowed_keys_hint()))?;
            cfg.save_dirty(&cfg_path, &baseline)?;
            let text = format!("{} = {} written to {}", key, value, cfg_path.display());
            emit(
                json,
                &serde_json::json!({ "key": key, "value": value, "path": cfg_path }),
                &text,
            );
            Ok(())
        }
        LlmCmd::Ask { prompt, path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            if prompt == "-" {
                use std::io::Read as _;
                let mut prompt = String::new();
                std::io::stdin().read_to_string(&mut prompt)?;
                return llm_ask(&root, &prompt, json, true);
            }
            llm_ask(&root, &prompt, json, false)
        }
        LlmCmd::Trace { cmd } => cmd_llm_trace(cmd, json),
        LlmCmd::Edit { path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let cfg_path = physis_config::RuntimeConfig::path_for(&root);
            if let Some(dir) = cfg_path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            if !cfg_path.is_file() {
                physis_config::RuntimeConfig::default().save(&cfg_path)?;
            }
            let editor = physis_config::env::system().get_or("EDITOR", "vi");
            let status = std::process::Command::new(&editor)
                .arg(&cfg_path)
                .status()
                .map_err(|e| anyhow::anyhow!("launch editor `{editor}`: {e}"))?;
            if status.success() {
                emit(
                    json,
                    &serde_json::json!({ "edited": cfg_path }),
                    &format!("edited {}", cfg_path.display()),
                );
            } else {
                anyhow::bail!("editor `{editor}` exited with {status}");
            }
            Ok(())
        }
    }
}

pub fn llm_ask(root: &std::path::Path, prompt: &str, json: bool, bare: bool) -> anyhow::Result<()> {
    #[cfg(feature = "llm")]
    {
        let mut provider = physis_interview::Llm::from_env(root);
        // Capture the round-trip before anything can fail on the reply: a
        // transport error is also something that happened, and the trace is
        // what makes "the model was called" checkable later.
        let started = std::time::Instant::now();
        let asked = provider.ask(prompt);
        match &asked {
            Ok((label, reply)) => {
                let _ = physis_runtime::llm_trace::record_for_root(
                    root,
                    "llm-ask",
                    label,
                    prompt,
                    Some(reply),
                    started.elapsed().as_millis() as u64,
                );
            }
            Err(_) => {
                let _ = physis_runtime::llm_trace::record_for_root(
                    root,
                    "llm-ask",
                    "unresolved",
                    prompt,
                    None,
                    started.elapsed().as_millis() as u64,
                );
            }
        }
        let (label, reply) = asked.map_err(|e| anyhow::anyhow!("{e}"))?;
        // Bare mode is the editor protocol: the reply alone, so
        // stdout is machine-consumable (a diff, a judgment, …).
        let text = if bare {
            reply.clone()
        } else {
            format!("{label}:\n{reply}")
        };
        emit(
            json,
            &serde_json::json!({ "model": label, "reply": reply }),
            &text,
        );
        Ok(())
    }
    #[cfg(not(feature = "llm"))]
    {
        let _ = (root, prompt, json, bare);
        anyhow::bail!("`physis llm ask` needs a build with `--features llm` (ollama by default, OpenAI-compatible via PHYSIS_OPENAI_URL/PHYSIS_OPENAI_KEY)")
    }
}

pub fn llm_status(root: &std::path::Path) -> String {
    // LLM provider status for `physis interview --llm`: resolved label, or why not.
    #[cfg(feature = "llm")]
    {
        let provider = physis_interview::Llm::from_env(root);
        match provider.probe() {
            Ok(label) => format!("ready ({label})"),
            Err(e) => format!("unavailable: {e}"),
        }
    }
    #[cfg(not(feature = "llm"))]
    {
        let _ = root;
        "not built in (rebuild with --features llm)".to_string()
    }
}

pub fn grade_answer(
    corpus: &physis_interview::Corpus,
    q: &physis_interview::QuizQuestion,
    answer: &str,
    use_llm: bool,
    root: &std::path::Path,
) -> physis_interview::QuizResult {
    #[cfg(feature = "llm")]
    {
        if use_llm {
            let mut provider = physis_interview::Llm::from_env(root);
            return physis_interview::grade_with(corpus, q, answer, Some(&mut provider));
        }
        physis_interview::grade_with(corpus, q, answer, None)
    }
    #[cfg(not(feature = "llm"))]
    {
        let _ = (use_llm, root);
        physis_interview::grade(corpus, q, answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_cognition::{ModelDescriptor, ModelRegistry, ModelRole, ModelStatus};

    fn row(id: &str, role: ModelRole, status: ModelStatus, note: Option<&str>) -> ModelDescriptor {
        ModelDescriptor {
            id: id.into(),
            role,
            path: String::new(),
            parameters: 0,
            memory_estimate: 0,
            capabilities: Vec::new(),
            status,
            note: note.map(str::to_string),
        }
    }

    #[test]
    fn render_roles_shows_selection_and_refusal_together() {
        let mut reg = ModelRegistry::new();
        reg.register(row(
            "lang:ollama:lfm2.5-2.6b",
            ModelRole::Score,
            ModelStatus::Loaded,
            Some("provider ollama:lfm2.5-2.6b; selects among provided candidates only"),
        ));
        reg.register(row(
            "embed:lfm-embedding-350m",
            ModelRole::Embed,
            ModelStatus::GateFailed,
            Some("semantic_self_test failed"),
        ));
        reg.register(row(
            "colbert-350m",
            ModelRole::Rerank,
            ModelStatus::Absent,
            Some("ColBERT rerank flag OFF"),
        ));
        let text = render_roles(&reg);
        assert!(text.contains("[loaded]"), "{text}");
        assert!(text.contains("[gate-failed]"), "{text}");
        assert!(text.contains("[absent]"), "{text}");
        assert!(text.contains("lang:ollama:lfm2.5-2.6b"));
        assert!(text.contains("semantic_self_test failed"));
        // refusal and selection are both visible: never a silent fallback
        assert!(text.lines().count() >= 3);
    }
}
