//! Persisted, source-scoped semantic tracking through the canonical observation log.
//!
//! Checkpoints are computational receipts, never observations of inferred facts.
//! Historical checkpoints are revalidated against their observation prefix before
//! reuse. Graph deltas conservatively invalidate a whole source-scoped query;
//! this is not fine-grained per-conclusion incremental truth maintenance.

use std::collections::{BTreeMap, BTreeSet};

use physis_kernel::{stable_id, Observation, RelationType};
use physis_query::{build_snapshot, Snapshot};
use serde::{Deserialize, Serialize};

use crate::{semantic, Runtime};

const SOURCE: &str = "semantic-tracking";
const MAX_CHECKPOINT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Checkpoint {
    version: u32,
    root: String,
    report: semantic::SemanticInspection,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrackingReceipt {
    pub report: semantic::SemanticInspection,
    pub checkpoint_seq: u64,
    pub previous_checkpoint: Option<u64>,
    pub previous_checkpoint_status: &'static str,
    pub changed_edges: usize,
    pub reused: bool,
    pub retracted: Vec<String>,
    pub retraction_unknown: bool,
    #[serde(skip)]
    pub observation: Observation,
}

/// Bounded presentation shared by MCP and the native GUI.
pub fn packet(receipt: &TrackingReceipt, limit: usize) -> serde_json::Value {
    let limit = limit.clamp(1, semantic::MAX_ROWS);
    let mut packet = semantic::packet(&receipt.report, None, None, limit);
    packet["tracking"] = serde_json::json!({
        "checkpoint_seq": receipt.checkpoint_seq,
        "previous_checkpoint": receipt.previous_checkpoint,
        "previous_checkpoint_status": receipt.previous_checkpoint_status,
        "changed_edges": receipt.changed_edges,
        "reused": receipt.reused,
        "retracted": receipt.retracted.iter().take(limit).collect::<Vec<_>>(),
        "retracted_truncated": receipt.retracted.len() > limit,
        "retraction_unknown": receipt.retraction_unknown,
        "scope": "source-level graph delta; affected source is recomputed, not per-conclusion incremental",
    });
    packet
}

type EdgeKey = (String, String, String);

fn graph(
    snap: &Snapshot,
    predicate: RelationType,
) -> Result<BTreeMap<EdgeKey, (String, Vec<u8>)>, String> {
    let now = chrono::Utc::now();
    let mut graph = BTreeMap::new();
    for edge in snap
        .edges
        .iter()
        .filter(|e| e.predicate == predicate && e.temporal.is_valid_at(now))
    {
        let key = (
            edge.source.0.clone(),
            edge.predicate.as_str().to_owned(),
            edge.target.0.clone(),
        );
        if graph.len() >= semantic::MAX_EDGES && !graph.contains_key(&key) {
            return Err(format!(
                "semantic input exceeds {} current edges",
                semantic::MAX_EDGES
            ));
        }
        graph.insert(
            key,
            (
                edge.source.0.clone(),
                serde_json::to_vec(edge).map_err(|e| e.to_string())?,
            ),
        );
    }
    Ok(graph)
}

/// Recompute or safely reuse one tracked query, then append a bounded receipt.
/// An old receipt is merely a hint until replay validates its entire result.
pub fn track(
    rt: &Runtime,
    source: &str,
    predicate: RelationType,
) -> Result<TrackingReceipt, String> {
    if !matches!(predicate, RelationType::Calls | RelationType::DependsOn) {
        return Err("tracking supports only CALLS and DEPENDS_ON".into());
    }
    if !rt.snap.entities.contains_key(source) {
        return Err(format!("unknown source entity: {source}"));
    }
    let root = std::fs::canonicalize(&rt.tree)
        .map_err(|e| format!("cannot canonicalize workspace: {e}"))?;
    let root = root.to_str().ok_or("workspace path is not UTF-8")?;
    let subject = format!(
        "semantic-tracking:{}",
        stable_id(&[root, source, predicate.as_str()])
    );
    let watermark = rt.snap.observations.iter().map(|o| o.seq).max();
    let latest = rt
        .snap
        .observations
        .iter()
        .rev()
        .find(|o| o.source.0 == SOURCE && o.subject == subject);
    let mut previous_checkpoint_status = if latest.is_some() {
        "invalid"
    } else {
        "absent"
    };
    let current = graph(&rt.snap, predicate)?;
    let mut previous_checkpoint = None;
    let mut changed_edges = current.len();
    let mut reused = false;
    let mut old_report = None;

    if let Some(obs) = latest.filter(|o| o.body.len() <= MAX_CHECKPOINT_BYTES) {
        if let Ok(checkpoint) = serde_json::from_str::<Checkpoint>(&obs.body) {
            if checkpoint.version == 1
                && checkpoint.root == root
                && checkpoint.report.source == source
                && checkpoint.report.predicate == predicate.as_str()
            {
                let old_watermark = checkpoint.report.observation_watermark;
                let prefix = rt
                    .snap
                    .observations
                    .iter()
                    .filter(|o| Some(o.seq) <= old_watermark)
                    .cloned()
                    .collect::<Vec<_>>();
                let old = build_snapshot(
                    &prefix,
                    checkpoint.report.revision.clone(),
                    Some(rt.tree.clone()),
                );
                if let Ok(replayed) = semantic::inspect(&old, source, predicate) {
                    if serde_json::to_value(&replayed).ok()
                        == serde_json::to_value(&checkpoint.report).ok()
                    {
                        let prior = graph(&old, predicate)?;
                        let keys = prior.keys().chain(current.keys()).collect::<BTreeSet<_>>();
                        changed_edges = 0;
                        let mut affects_source = false;
                        for key in keys {
                            if prior.get(key) != current.get(key) {
                                changed_edges += 1;
                                for (node, _) in prior.get(key).into_iter().chain(current.get(key))
                                {
                                    affects_source |= checkpoint
                                        .report
                                        .projection
                                        .member_mapping
                                        .contains_key(node);
                                }
                            }
                        }
                        previous_checkpoint = Some(obs.seq);
                        previous_checkpoint_status = "validated";
                        reused = !affects_source;
                        old_report = Some(checkpoint.report);
                    }
                }
            }
        }
    }
    let mut report = if reused {
        let mut report = old_report
            .as_ref()
            .expect("reuse requires validated checkpoint")
            .clone();
        report.revision.clone_from(&rt.snap.revision);
        report.observation_watermark = watermark;
        report.projection.revision.clone_from(&rt.snap.revision);
        // Reused support belongs to this checkpoint's revision at every level.
        for fact in &mut report.derived {
            fact.assertion.revision.clone_from(&rt.snap.revision);
            for justification in &mut fact.explanation.justifications {
                justification.revision.clone_from(&rt.snap.revision);
            }
        }
        report
    } else {
        semantic::inspect(&rt.snap, source, predicate)?
    };
    // Never label an absent conclusion retracted if a bounded search was truncated.
    let retraction_unknown = report.truncated || previous_checkpoint_status == "invalid";
    let retracted = if retraction_unknown {
        Vec::new()
    } else {
        let current_targets = report
            .derived
            .iter()
            .map(|d| d.assertion.object.as_str())
            .collect::<BTreeSet<_>>();
        old_report
            .as_ref()
            .into_iter()
            .flat_map(|old| old.derived.iter())
            .map(|d| d.assertion.object.clone())
            .filter(|target| !current_targets.contains(target.as_str()))
            .collect()
    };
    let body = serde_json::to_string(&Checkpoint {
        version: 1,
        root: root.to_owned(),
        report: report.clone(),
    })
    .map_err(|e| e.to_string())?;
    if body.len() > MAX_CHECKPOINT_BYTES {
        return Err("semantic checkpoint exceeds 4 MiB".into());
    }
    let observation = Observation::new(SOURCE, subject)
        .with_body(body)
        .by("semantic:track");
    let saved = physis_store::append_observation_if(&rt.paths, observation, |existing| {
        Ok(existing.last().map(|o| o.seq) == watermark)
    })
    .map_err(|e| format!("cannot record semantic checkpoint: {e}"))?
    .ok_or_else(|| "world observations changed; reload before tracking".to_owned())?;
    // The receipt cites the snapshot prior to this append, not itself.
    report.observation_watermark = watermark;
    Ok(TrackingReceipt {
        report,
        checkpoint_seq: saved.seq,
        previous_checkpoint,
        previous_checkpoint_status,
        changed_edges,
        reused,
        retracted,
        retraction_unknown,
        observation: saved,
    })
}
