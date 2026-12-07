//! Causal action records: intention, grounds, choice, effect, verification.
//!
//! The five propositions an agent records when it acts, kept separate because
//! the agent's stated reason is not proof of causation: what it *intended*,
//! what *actually changed*, and whether the change was *verified* are three
//! different claims from three different sources. See
//! `docs/plans/2026-11-14-causal-action-records.md` for the PROV-O / OTel
//! GenAI mapping and the slice order.
//!
//! Storage follows the `trace.rs` pattern exactly: one `causal:<id>`
//! observation with a JSON body, read back by pure functions over an
//! observation slice. No second append-only store.

use serde::{Deserialize, Serialize};

use physis_kernel::Observation;

/// Whether the recorded effect satisfied the recorded intention — as judged by
/// the verifier, never by the acting agent. `unverified` is a state, not a
/// failure: an action can be real, effective and simply not yet checked.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verification {
    #[default]
    Unverified,
    Passed,
    Failed,
}

/// One acted-upon step in the world, with the evidence trail that makes its
/// causality checkable rather than narrated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CausalActionRecord {
    /// Stable id; the observation subject is `causal:<id>`.
    pub id: String,
    /// 1 — Intention: the world state this action was trying to achieve.
    pub goal: String,
    /// 2 — Grounds: the world revision the action was decided against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_before: Option<String>,
    /// 2 — Grounds: observation seqs and constraint ids that justified acting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub because: Vec<String>,
    /// 3 — Choice: the operation taken (argv, op id).
    pub chosen_action: String,
    /// 3 — Choice: who requested the action, as declared by the calling
    /// surface. `None` = not declared; surfaces show the absence, they do
    /// not invent a name. Mirrors `physis_act::Transaction::actor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The AoE instance that ran the action, from `AOE_INSTANCE_ID` when the
    /// worker exposed it. `None` = not declared; surfaces show the absence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The AOS goal/task the worker ran under (`AOS_GOAL_ID`/`AOS_TASK_ID`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// 3 — Choice: operations considered and not taken. Honest-empty until the
    /// router reports what it considered; never back-filled with guesses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<String>,
    /// 3 — Choice: the predicate the chosen action was expected to satisfy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_effect: Option<String>,
    /// 4 — Effect: the world revision after the action ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_after: Option<String>,
    /// 4 — Effect: measured change — delta id, receipt id, or the file-lineage
    /// summary (`reads=N writes=M`). Recorded, not narrated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_delta: Option<String>,
    /// 5 — Verification: the verifier's verdict. Defaults to unverified; a
    /// record that skips this field stays honest rather than claiming pass.
    #[serde(default)]
    pub verification: Verification,
    /// The replay fixture that reproduced this step, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<String>,
    // ── reproducibility pins: recorded for replay precondition checks ──
    /// Tool versions the action ran under (`cargo` → `1.98.1`, …).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub tool_versions: std::collections::BTreeMap<String, String>,
    /// Model identifier when a model round-trip was part of the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Prompt digest — never the prompt body (trace-capture rule).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_digest: Option<String>,
    /// Capability grants the action was authorized under.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capability_grants: Vec<String>,
    /// Fingerprint of the environment state the action ran in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_fingerprint: Option<String>,
    // ── reflex evidence (Harness P2): recorded by the reflex/guarded paths ──
    /// The typed predicate/trigger that matched, when a reflex selected this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_predicate: Option<String>,
    /// Observation seqs the decision cited (the exact evidence).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_seqs: Vec<u64>,
    /// The reflex procedure that answered, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reflex_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reflex_version: Option<u32>,
    /// The shield/authorization verdict the action ran under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<String>,
    /// Why an execution stopped at a safe boundary (preemption), if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<String>,
    /// What actually ran when it differs from `chosen_action`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executed_action: Option<String>,
    /// Wall time the action took, when measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// Model calls the action cost. None = not measured, never a default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_calls: Option<u32>,
    /// Epoch millis, same clock as `trace::now_ms`.
    pub at_ms: u128,
}

impl CausalActionRecord {
    /// The append-only form: one `causal:<id>` observation carrying the whole
    /// record, so a single row is self-contained.
    pub fn to_observations(&self) -> Vec<Observation> {
        vec![Observation::new("causal", format!("causal:{}", self.id))
            .with_body(serde_json::to_string(self).unwrap_or_default())
            .by("physis:cognition")]
    }

    /// The `causal:` subject this record is stored under.
    pub fn subject(&self) -> String {
        format!("causal:{}", self.id)
    }
}

/// Every causal action record in `observations`, oldest first (log order).
///
/// Rows whose body does not parse are skipped rather than failing the read: a
/// truncated or hand-edited log loses one record, not the whole view.
pub fn causal_records_in(observations: &[Observation]) -> Vec<CausalActionRecord> {
    observations
        .iter()
        .filter(|o| o.subject.starts_with("causal:"))
        .filter_map(|o| serde_json::from_str::<CausalActionRecord>(&o.body).ok())
        .collect()
}

/// The record for `id`. The `causal:` prefix is optional so a caller can pass
/// the id it read from a log row or the bare id it got from a user.
pub fn find_causal(observations: &[Observation], id: &str) -> Option<CausalActionRecord> {
    let id = id.strip_prefix("causal:").unwrap_or(id);
    causal_records_in(observations)
        .into_iter()
        .find(|r| r.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_tags_round_trip_and_legacy_records_parse() {
        let mut record = record();
        record.session_id = Some("s1".into());
        record.goal_id = Some("g1".into());
        record.task_id = Some("t1".into());
        let json = serde_json::to_string(&record).expect("serialize");
        let back: CausalActionRecord = serde_json::from_str(&json).expect("parse");
        assert_eq!(back.session_id.as_deref(), Some("s1"));
        assert_eq!(back.goal_id.as_deref(), Some("g1"));
        assert_eq!(back.task_id.as_deref(), Some("t1"));

        // A record written before these fields existed still parses.
        let legacy = serde_json::json!({
            "id": "old", "goal": "g", "chosen_action": "a",
            "verification": "unverified", "at_ms": 1
        });
        let parsed: CausalActionRecord = serde_json::from_value(legacy).expect("legacy parse");
        assert!(parsed.session_id.is_none());
        assert!(parsed.goal_id.is_none());
        assert!(parsed.task_id.is_none());
    }

    fn record() -> CausalActionRecord {
        CausalActionRecord {
            id: "act-17".into(),
            goal: "tests green on the feature branch".into(),
            world_before: Some("revision:42".into()),
            because: vec!["observation:17".into(), "constraint:9".into()],
            chosen_action: "cargo test -p physis-cognition".into(),
            actor: None,
            session_id: None,
            goal_id: None,
            task_id: None,
            alternatives: vec!["cargo test --workspace".into()],
            expected_effect: Some("predicate:tests-green".into()),
            world_after: Some("revision:43".into()),
            actual_delta: Some("reads=12 writes=3".into()),
            verification: Verification::Passed,
            replay: Some("fixture:12".into()),
            tool_versions: [("cargo".to_string(), "1.98.1".to_string())].into(),
            model_id: None,
            prompt_digest: Some("sha256:abcd".into()),
            capability_grants: vec!["process.local".into()],
            env_fingerprint: Some("fp:1".into()),
            matched_predicate: None,
            evidence_seqs: Vec::new(),
            reflex_id: None,
            reflex_version: None,
            authorization: None,
            interrupted: None,
            executed_action: None,
            latency_ms: None,
            model_calls: None,
            at_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn reflex_fields_round_trip_and_old_records_still_parse() {
        let mut record = record();
        record.matched_predicate = Some("ResolveSymbol:alpha".into());
        record.evidence_seqs = vec![0, 7];
        record.reflex_id = Some("ResolveSymbol:alpha:v7".into());
        record.reflex_version = Some(2);
        record.authorization = Some("shield: allow process.local".into());
        record.interrupted = Some("WorldRevisionChanged { recorded: 7, current: 8 }".into());
        record.executed_action = Some("cargo test -p physis-cognition --lib".into());
        record.latency_ms = Some(1_234);
        record.model_calls = Some(0);
        let observations = record.to_observations();
        let back = find_causal(&observations, "act-17").expect("found");
        assert_eq!(back, record, "every reflex field must survive the log");

        // An old record (written before these fields existed) still parses:
        // the absence is the honest state, not a zero.
        let mut legacy = serde_json::to_value(&record).unwrap();
        let obj = legacy.as_object_mut().unwrap();
        for key in [
            "matched_predicate",
            "evidence_seqs",
            "reflex_id",
            "reflex_version",
            "authorization",
            "interrupted",
            "executed_action",
            "latency_ms",
            "model_calls",
        ] {
            obj.remove(key);
        }
        let parsed: CausalActionRecord = serde_json::from_value(legacy).expect("old record parses");
        assert!(
            parsed.model_calls.is_none(),
            "an unmeasured action is None, never 0"
        );
        assert!(parsed.evidence_seqs.is_empty());
    }

    #[test]
    fn a_record_round_trips_through_the_observation_log() {
        let record = record();
        let observations = record.to_observations();
        assert_eq!(observations.len(), 1);
        assert_eq!(observations[0].subject, "causal:act-17");
        assert_eq!(observations[0].source.0, "causal");
        let back = find_causal(&observations, "act-17").expect("found");
        assert_eq!(back, record);
    }

    #[test]
    fn the_prefix_is_optional_when_finding() {
        let observations = record().to_observations();
        assert!(find_causal(&observations, "causal:act-17").is_some());
        assert!(find_causal(&observations, "act-17").is_some());
        assert!(find_causal(&observations, "act-18").is_none());
    }

    #[test]
    fn a_malformed_row_is_skipped_not_fatal() {
        let mut observations = record().to_observations();
        observations.push(Observation::new("causal", "causal:broken").with_body("{not json"));
        let records = causal_records_in(&observations);
        assert_eq!(records.len(), 1, "the good row survives");
        assert!(find_causal(&observations, "broken").is_none());
    }

    #[test]
    fn unverified_survives_serialization_as_the_honest_default() {
        let mut r = record();
        r.verification = Verification::Unverified;
        let back = find_causal(&r.to_observations(), "act-17").unwrap();
        assert_eq!(back.verification, Verification::Unverified);
    }

    #[test]
    fn actor_is_recorded_when_declared_and_absent_when_not() {
        let mut r = record();
        r.actor = Some("operator:gio".into());
        let back = find_causal(&r.to_observations(), "act-17").unwrap();
        assert_eq!(back.actor.as_deref(), Some("operator:gio"));
        let unnamed = record();
        assert!(unnamed.actor.is_none());
        let body = unnamed.to_observations()[0].body.clone();
        assert!(
            !body.contains("actor"),
            "an undeclared actor must not appear in the body: {body}"
        );
    }

    #[test]
    fn empty_optionals_do_not_appear_in_the_body() {
        let mut r = record();
        r.alternatives.clear();
        r.model_id = None;
        let body = r.to_observations()[0].body.clone();
        assert!(!body.contains("alternatives"), "{body}");
        assert!(!body.contains("model_id"), "{body}");
    }

    #[test]
    fn the_five_propositions_stay_separate_fields() {
        // Intention (goal) vs effect (actual_delta) vs verification are three
        // different claims; a serializer that merged them would make the
        // agent's narration look like proof.
        let r = record();
        assert_ne!(r.goal, r.actual_delta.clone().unwrap());
        assert!(matches!(r.verification, Verification::Passed));
    }
}
