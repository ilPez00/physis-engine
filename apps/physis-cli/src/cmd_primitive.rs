//! `physis primitive …` — inspect, run, edit, and version cognitive
//! primitives.
//!
//! Primitives are the editable substrate the cognition cascade executes. Edits
//! are appended to `.physis-next/primitives.jsonl`; the current definition is
//! the last row per id and rollback appends a copy, so history is never
//! rewritten. Builtins are fallbacks, not stored rows.
//!
//! Split out of `main.rs` to keep the versioning logic readable on its own.

use std::path::PathBuf;

use clap::Subcommand;
use physis_config::env::Env;

use crate::render::emit;

#[derive(Subcommand)]
pub enum PrimitiveCmd {
    /// List every primitive (builtins + edits overlaid).
    List {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Show one primitive's full card.
    Show {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Show a primitive's edit history (seq, at, actor, note).
    History {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Execute a primitive against the current world graph.
    Run {
        id: String,
        /// Inputs as name=value pairs (e.g. --arg symbol=symbol:src/lib.rs::f).
        #[arg(long = "arg")]
        args: Vec<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Edit a primitive's definition in $EDITOR; the edit is validated and
    /// versioned (append-only). Nothing is written on validation failure.
    Edit {
        id: String,
        /// Change note recorded with the new version.
        #[arg(long, default_value = "manual edit")]
        note: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Roll a primitive back by appending a copy of an older version.
    Rollback {
        id: String,
        seq: u64,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Report discovered primitives whose recorded use is below `--min-uses`.
    /// Read-only: retiring stays an explicit command.
    Unused {
        #[arg(long, default_value_t = 1)]
        min_uses: u64,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Retire a primitive by appending a tombstone. Append-only: the
    /// definition stays in history, `show`/`list`/dependency checks stop
    /// resolving it, and `rollback` to an earlier seq un-retires it.
    Retire {
        id: String,
        #[arg(long, default_value = "retired")]
        note: String,
        #[arg(long, default_value = "cli")]
        actor: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Discover primitives from data and ingest through the validation gate.
    /// Routes: `events` (certified repetition patterns from event log),
    /// `code` (non-builtin-covered edge predicates from snapshot), `all`.
    /// Candidates are admitted only via `validate` + examples on the live
    /// snapshot; rejections write nothing (append-only safety).
    Discover {
        /// Source: `events`, `code`, or `all`.
        #[arg(long, default_value = "events")]
        from: String,
        /// Minimum support / edge count threshold.
        #[arg(long, default_value_t = 3)]
        support: usize,
        /// Actor stamped into admitted primitive provenance.
        #[arg(long, default_value = "cli")]
        actor: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

pub fn parse_primitive_args(
    args: &[String],
) -> anyhow::Result<std::collections::BTreeMap<String, String>> {
    let mut m = std::collections::BTreeMap::new();
    for a in args {
        let Some((k, v)) = a.split_once('=') else {
            anyhow::bail!("--arg must be name=value, got `{a}`");
        };
        m.insert(k.to_string(), v.to_string());
    }
    Ok(m)
}

pub fn render_primitive_card(
    p: &physis_cognition::CogPrimitive,
    edited: bool,
    used_by: &[String],
) -> String {
    let mut o = format!(
        "◈ primitive:{}{}\n\n",
        p.id,
        if edited {
            "  (edited — versioned in .physis-next/primitives.jsonl)"
        } else {
            "  (builtin)"
        }
    );
    o.push_str(&format!("name         {}\n", p.name));
    o.push_str(&format!("description  {}\n", p.description));
    o.push_str(&format!("cost_class   {}\n", p.cost_class));
    let ports = |ps: &[physis_cognition::Port]| -> String {
        if ps.is_empty() {
            "(none)".into()
        } else {
            ps.iter()
                .map(|p| format!("{}:{:?}", p.name, p.kind))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    o.push_str(&format!("inputs       {}\n", ports(&p.inputs)));
    o.push_str(&format!("outputs      {}\n", ports(&p.outputs)));
    o.push_str(&format!("implementation {:?}\n", p.implementation));
    if !p.invariants.is_empty() {
        o.push_str("invariants\n");
        for i in &p.invariants {
            o.push_str(&format!("  - {i}\n"));
        }
    }
    o.push_str(&format!(
        "used by      {}\n",
        if used_by.is_empty() {
            "(none)".into()
        } else {
            used_by.join(", ")
        }
    ));
    for e in &p.examples {
        let args: Vec<String> = e.input.iter().map(|(k, v)| format!("{k}={v}")).collect();
        o.push_str(&format!(
            "example      {} → {}\n",
            args.join(" "),
            e.expect_note
        ));
    }
    o.push_str(&format!("confidence   {}\n", p.confidence_policy));
    o.push_str(&format!("provenance   {}\n", p.provenance));
    o
}

pub fn cmd_primitive(cmd: PrimitiveCmd, json: bool) -> anyhow::Result<()> {
    use physis_cognition::CogPrimitive;
    match cmd {
        PrimitiveCmd::List { path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let rt = physis_runtime::Runtime::load(&root)?;
            let mut text = String::from("PRIMITIVES\n");
            for p in rt.list_primitives() {
                text.push_str(&format!(
                    "  {:<12} cost={} {}\n",
                    p.id, p.cost_class, p.description
                ));
            }
            emit(json, &serde_json::json!(rt.list_primitives()), &text);
            Ok(())
        }
        PrimitiveCmd::Show { id, path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let rt = physis_runtime::Runtime::load(&root)?;
            let Some(p) = rt.primitive(&id) else {
                anyhow::bail!("unknown primitive `{id}` (physis primitive list)");
            };
            let edited = rt.primitive_is_edited(&id);
            let used_by = rt.primitive_used_by(&id);
            let text = render_primitive_card(&p, edited, &used_by);
            emit(
                json,
                &serde_json::json!({ "primitive": p, "edited": edited, "used_by": used_by }),
                &text,
            );
            Ok(())
        }
        PrimitiveCmd::History { id, path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let rt = physis_runtime::Runtime::load(&root)?;
            let hist = rt.primitive_history(&id);
            let mut text = format!("HISTORY {id}\n");
            if hist.is_empty() {
                text.push_str("  (builtin, unedited)\n");
            }
            for (seq, at, actor, note, _) in &hist {
                text.push_str(&format!("  #{seq} {at} {actor} — {note}\n"));
            }
            emit(json, &serde_json::json!(hist), &text);
            Ok(())
        }
        PrimitiveCmd::Run { id, args, path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let rt = physis_runtime::Runtime::load(&root)?;
            let input = parse_primitive_args(&args)?;
            let outcome = rt.run_primitive(&id, input);
            let mut text = format!("OUTCOME {}\n", outcome.backend);
            for v in &outcome.values {
                text.push_str(&format!("  {v}\n"));
            }
            for n in &outcome.notes {
                text.push_str(&format!("  note: {n}\n"));
            }
            text.push_str(&format!("cost_class {}\n", outcome.cost_class));
            emit(json, &serde_json::json!(outcome), &text);
            Ok(())
        }
        PrimitiveCmd::Edit { id, note, path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let mut rt = physis_runtime::Runtime::load(&root)?;
            let Some(def) = rt.primitive(&id) else {
                anyhow::bail!("unknown primitive `{id}`");
            };
            let tmp = std::env::temp_dir().join(format!(
                "physis-primitive-{}-{}.json",
                std::process::id(),
                id.replace('/', "_")
            ));
            std::fs::write(&tmp, serde_json::to_string_pretty(&def)?)?;
            let editor = physis_config::env::system().get_or("EDITOR", "vi");
            let status = std::process::Command::new(&editor)
                .arg(&tmp)
                .status()
                .map_err(|e| anyhow::anyhow!("launch editor `{editor}`: {e}"))?;
            if !status.success() {
                anyhow::bail!("editor `{editor}` exited with {status}");
            }
            let edited: CogPrimitive = serde_json::from_str(&std::fs::read_to_string(&tmp)?)?;
            std::fs::remove_file(&tmp).ok();
            let seq = rt.save_primitive_edit(&id, edited, &note, "cli")?;
            let text = format!("primitive {id} v{seq} written (validated + examples run)");
            emit(
                json,
                &serde_json::json!({ "id": id, "seq": seq, "note": note }),
                &text,
            );
            Ok(())
        }
        PrimitiveCmd::Rollback { id, seq, path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let mut rt = physis_runtime::Runtime::load(&root)?;
            let new_seq = rt.rollback_primitive(&id, seq)?;
            let text = format!("primitive {id}: rollback to #{seq} appended as #{new_seq}");
            emit(
                json,
                &serde_json::json!({ "id": id, "rolled_back_to": seq, "seq": new_seq }),
                &text,
            );
            Ok(())
        }
        PrimitiveCmd::Unused { min_uses, path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let rt = physis_runtime::Runtime::load(&root)?;
            let telemetry = rt.cognition_snapshot();
            let rows = physis_runtime::primitives::unused_discovered(
                &rt.list_primitives(),
                &telemetry.primitive_uses,
                min_uses,
            );
            let measured = telemetry.seeded_from_disk || !telemetry.primitive_uses.is_empty();
            let mut text = format!(
                "UNUSED DISCOVERED PRIMITIVES (min_uses={min_uses}, telemetry={})\n",
                if measured { "seeded" } else { "fresh" }
            );
            if rows.is_empty() {
                text.push_str("  (none below the threshold)\n");
            }
            for (id, uses) in &rows {
                text.push_str(&format!("  {id} uses={uses}\n"));
            }
            if !measured {
                text.push_str(
                    "  note: no usage telemetry recorded in this process or on disk — these are\n        unmeasured, not proven unused. Run `physis cognition --log` first.\n",
                );
            }
            emit(
                json,
                &serde_json::json!({ "measured": measured, "min_uses": min_uses, "unused": rows }),
                &text,
            );
            Ok(())
        }
        PrimitiveCmd::Retire {
            id,
            note,
            actor,
            path,
        } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let mut rt = physis_runtime::Runtime::load(&root)?;
            let seq = rt.retire_primitive(&id, &note, &actor)?;
            let text = format!(
                "primitive {id} retired at #{seq} ({actor}); history kept, `rollback` restores it"
            );
            emit(
                json,
                &serde_json::json!({ "id": id, "retired": true, "seq": seq, "actor": actor }),
                &text,
            );
            Ok(())
        }
        PrimitiveCmd::Discover {
            from,
            support,
            actor,
            path,
        } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let mut rt = physis_runtime::Runtime::load(&root)?;
            let mut results = Vec::new();
            let mut tested = 0usize;
            let mode = from.to_ascii_lowercase();
            if mode == "events" || mode == "all" {
                let report = rt.ingest_discovered_primitives(support, &actor)?;
                tested += report.tested;
                results.extend(report.candidates);
            }
            if mode == "code" || mode == "all" {
                let report = rt.ingest_primitives_from_code_structure(support, &actor)?;
                tested += report.tested;
                results.extend(report.candidates);
            }
            if mode != "events" && mode != "code" && mode != "all" {
                anyhow::bail!("unknown --from `{from}` (use events, code, or all)");
            }
            let accepted = results.iter().filter(|r| r.status == "accepted").count();
            let rejected = results.iter().filter(|r| r.status == "rejected").count();
            let skipped = results.iter().filter(|r| r.status == "skipped").count();
            let unchanged = results.iter().filter(|r| r.status == "unchanged").count();
            // The denominator is part of the claim: frequency is the fit.
            let mut text = format!(
                "PRIMITIVE DISCOVER (from={mode}, support={support}, actor={actor})\n  selection: {accepted} accepted of {tested} examined\n  accepted={accepted} unchanged={unchanged} rejected={rejected} skipped={skipped} total={}\n",
                results.len()
            );
            if results.is_empty() {
                text.push_str(
                    "  (no discoverable primitives — observe more data or lower --support)\n",
                );
            }
            for r in &results {
                let seq = r.seq.map(|s| format!(" seq={s}")).unwrap_or_default();
                let reason = r
                    .reason
                    .as_deref()
                    .map(|s| format!(" — {s}"))
                    .unwrap_or_default();
                text.push_str(&format!(
                    "  {} {}{}{}\n",
                    r.status, r.primitive_id, seq, reason
                ));
            }
            emit(
                json,
                &serde_json::json!({
                    "from": mode,
                    "support": support,
                    "actor": actor,
                    "accepted": accepted,
                    "unchanged": unchanged,
                    "rejected": rejected,
                    "skipped": skipped,
                    "results": results,
                }),
                &text,
            );
            Ok(())
        }
    }
}
