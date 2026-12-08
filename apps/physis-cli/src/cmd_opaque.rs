//! `physis opaque mint|resolve|inspect` — denotation-free handles
//! over entities (Semantic ABI spine; design: plan §28, share
//! 6b16f5d1 turn 21: "Physis owns denotation. The model operates
//! on structure.").
//!
//! A handle is `Ω-<48-bit sha256 prefix of the entity id>` —
//! deterministic, storage-free. `mint` derives it (entity must
//! exist), `resolve` maps it back by scanning the entity universe
//! (operator-side; denotation revealed only there), `inspect`
//! shows structure only (kind, relation-predicate counts, seq
//! range) — never names or paths, in either output mode.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::Result;
use physis_config::env::Env;
use physis_query::Snapshot;

/// Opaque-handle subcommands (clap wiring lives in `main.rs`).
#[derive(clap::Subcommand)]
pub enum OpaqueCmd {
    /// Derive the opaque handle for an existing entity id.
    Mint { entity: String },
    /// Resolve a handle back to its entity id (operator-side).
    Resolve { handle: String },
    /// Structure-only view of a handle: kind, relation counts, seqs.
    /// Never prints names or paths.
    Inspect { handle: String },
}

fn handle_of(entity: &str) -> String {
    physis_kernel::opaque::handle_of(entity, "")
}

const KEEP_PREFIXES: &[&str] = &["assumption-set:", "txn:", "question:", "lens:", "view:"];

fn entity_universe(snap: &Snapshot) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    for e in &snap.edges {
        out.insert(e.source.0.clone());
        out.insert(e.target.0.clone());
    }
    for obs in &snap.observations {
        let s = &obs.subject;
        if s.starts_with("rel|") || KEEP_PREFIXES.iter().any(|p| s.starts_with(p)) {
            continue;
        }
        if s.contains(':') {
            out.insert(s.clone());
        }
    }
    out
}

fn resolve_in(snap: &Snapshot, handle: &str) -> Vec<String> {
    entity_universe(snap)
        .into_iter()
        .filter(|e| handle_of(e) == handle)
        .collect()
}

fn refuse(json: bool, detail: &str) -> ! {
    if json {
        println!(
            "{}",
            serde_json::json!({"state": "refused", "detail": detail})
        );
    } else {
        eprintln!("REFUSED: {detail}");
    }
    std::process::exit(2);
}

pub fn cmd_opaque_mint(entity: String, path: PathBuf, json: bool, env: &dyn Env) -> Result<()> {
    let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
    if !entity_universe(&rt.snap).contains(&entity) {
        refuse(json, &format!("unknown entity: {entity}"));
    }
    let handle = handle_of(&entity);
    if json {
        println!(
            "{}",
            serde_json::json!({"state": "minted", "handle": handle, "entity": entity})
        );
    } else {
        println!("HANDLE {handle} entity={entity}");
    }
    Ok(())
}

pub fn cmd_opaque_resolve(handle: String, path: PathBuf, json: bool, env: &dyn Env) -> Result<()> {
    let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
    let matches = resolve_in(&rt.snap, handle.trim());
    match matches.len() {
        0 => refuse(json, &format!("unknown handle: {handle}")),
        1 => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"state": "resolved", "handle": handle.trim(), "entity": matches[0]})
                );
            } else {
                println!("ENTITY {}", matches[0]);
            }
            Ok(())
        }
        n => refuse(
            json,
            &format!("handle collision: {handle} matches {n} entities"),
        ),
    }
}

pub fn cmd_opaque_inspect(handle: String, path: PathBuf, json: bool, env: &dyn Env) -> Result<()> {
    let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
    let snap = &rt.snap;
    let matches = resolve_in(snap, handle.trim());
    let entity = match matches.len() {
        0 => refuse(json, &format!("unknown handle: {handle}")),
        1 => matches[0].clone(),
        n => refuse(
            json,
            &format!("handle collision: {handle} matches {n} entities"),
        ),
    };
    let kind = entity.split(':').next().unwrap_or("").to_string();
    let mut rel_out: BTreeMap<String, usize> = BTreeMap::new();
    let mut rel_in: BTreeMap<String, usize> = BTreeMap::new();
    let mut seq_min = u64::MAX;
    let mut seq_max = 0u64;
    for e in &snap.edges {
        let pred = e.predicate.as_str().to_string();
        if e.source.0 == entity {
            *rel_out.entry(pred.clone()).or_insert(0) += 1;
            for s in &e.provenance {
                seq_min = seq_min.min(*s);
                seq_max = seq_max.max(*s);
            }
        }
        if e.target.0 == entity {
            *rel_in.entry(pred).or_insert(0) += 1;
            for s in &e.provenance {
                seq_min = seq_min.min(*s);
                seq_max = seq_max.max(*s);
            }
        }
    }
    for obs in &snap.observations {
        if obs.subject == entity {
            seq_min = seq_min.min(obs.seq);
            seq_max = seq_max.max(obs.seq);
        }
    }
    if seq_min == u64::MAX {
        seq_min = 0;
    }
    if json {
        println!(
            "{}",
            serde_json::json!({
                "state": "inspected",
                "handle": handle.trim(),
                "kind": kind,
                "relations_out": rel_out,
                "relations_in": rel_in,
                "seqs": [seq_min, seq_max],
            })
        );
    } else {
        let fmt_counts = |m: &BTreeMap<String, usize>| {
            if m.is_empty() {
                "none".to_string()
            } else {
                m.iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        };
        println!("OPAQUE {}", handle.trim());
        println!("  kind: {kind}");
        println!("  relations_out: {}", fmt_counts(&rel_out));
        println!("  relations_in: {}", fmt_counts(&rel_in));
        println!("  seqs: {seq_min}..{seq_max}");
    }
    Ok(())
}
