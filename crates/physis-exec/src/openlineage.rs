//! OpenLineage export for executed actions.
//!
//! The only receipt form Physis persists is the observation `physis-exec`
//! writes after a run (`world.rs:107`): `source="exec"`,
//! `subject="receipt:<id>"`, body `executor=… target=… verdict=… exit=…`.
//! That is the whole truth available on disk, so that is the whole truth this
//! exporter emits.
//!
//! `inputs` and `outputs` come from the receipt's strace file trace
//! (`world.rs` stores the exact paths as `read_paths`/`write_paths` props).
//! A receipt that was never traced has no such props, and its event keeps
//! empty datasets: an event with empty datasets is honest; a fabricated edge
//! is not. (Status: implemented in `6a0baef14`; the live end-to-end probe —
//! `exec --run -- cp in.txt out2.txt` → lineage START/COMPLETE with
//! `inputs: ["in.txt"]`, `outputs: ["out2.txt"]` — is recorded in the
//! 2026-11-14 full review.)
//!
//! Lifecycle: OpenLineage requires one `START` and one terminal
//! (`COMPLETE`/`FAIL`/`ABORT`) event per run. A receipt only exists once the
//! run finished, so both events carry the receipt's own timestamp and the run
//! facet says `observed_at_completion: true`. Back-dating a START we did not
//! observe would be the same lie as inventing a dataset.
//!
//! Run ids are RFC 9562 **version 8** (application-defined), derived from the
//! receipt id. They parse as UUIDs for consumers, are stable across exports,
//! and do not pretend to be v4 randomness or v5 name hashing.

use physis_kernel::Observation;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const PRODUCER: &str = "https://github.com/ilPez00/physis-next";

/// Facet schema URL. Pinned to the crate version, never to a branch: OpenLineage
/// requires a pointer that cannot change underneath a consumer.
fn facet_schema_url() -> String {
    format!(
        "{PRODUCER}/blob/v{}/docs/schemas/physis-receipt-run-facet.json",
        env!("CARGO_PKG_VERSION")
    )
}

/// Deterministic UUID-shaped id: SHA-256 truncated to 16 bytes, marked v8.
pub fn run_uuid(receipt_id: &str) -> String {
    let digest = Sha256::digest(receipt_id.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80; // version 8
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // RFC variant
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Read `key=value` pairs out of a receipt body. Values keep their spaces.
fn field<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    body.split_whitespace()
        .filter_map(|token| token.split_once('='))
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
}

/// The parts of a receipt the exporter can stand behind: a non-empty id and a
/// verdict that maps to a real terminal state. Anything else is reported as
/// rejected rather than exported as `OTHER`, which would look like a run that
/// finished without a result.
fn receipt(id: &str, verdict: &str) -> Option<&'static str> {
    if id.is_empty() {
        return None;
    }
    match verdict {
        "pass" => Some("COMPLETE"),
        "fail" => Some("FAIL"),
        _ => None,
    }
}

fn event(obs: &Observation, receipt_id: &str, event_type: &str) -> Value {
    json!({
        "eventType": event_type,
        "eventTime": obs.at.to_rfc3339(),
        "run": {
            "runId": run_uuid(receipt_id),
            "facets": {
                "physis_receipt": {
                    "_producer": PRODUCER,
                    "_schemaURL": facet_schema_url(),
                    "id": receipt_id,
                    "executor": field(&obs.body, "executor").unwrap_or("unknown"),
                    "target": field(&obs.body, "target").unwrap_or("unknown"),
                    "exit": field(&obs.body, "exit").unwrap_or("unknown"),
                    "verdict": field(&obs.body, "verdict").unwrap_or("unknown"),
                    // How the file lineage below was obtained: `strace` when
                    // traced, `off`/`unavailable` when not — absence of
                    // datasets must be readable as "not traced" vs "touched
                    // nothing".
                    "traced": obs.props.get("traced").map(String::as_str).unwrap_or("off"),
                    // The START is emitted here, not observed earlier.
                    "observed_at_completion": event_type != "START",
                }
            }
        },
        "job": {"namespace": "physis", "name": "action.execute"},
        "inputs": datasets(obs.props.get("read_paths")),
        "outputs": datasets(obs.props.get("write_paths")),
        "producer": PRODUCER,
        "schemaURL": "https://openlineage.io/spec/1-0-0/OpenLineage.json#/definitions/RunEvent"
    })
}

/// File paths recorded by the tracer (`trace.rs`) as OpenLineage datasets.
/// The props hold compact JSON arrays; a receipt that was never traced has no
/// such prop and exports `[]` — the honest empty the `no_dataset_is_invented`
/// control pins. A malformed array exports `[]` too: a broken claim is lost,
/// not replaced with an invented one.
fn datasets(prop: Option<&String>) -> Vec<Value> {
    prop.and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
        .map(|paths| {
            paths
                .into_iter()
                .map(|name| json!({"namespace": "file", "name": name, "facets": {}}))
                .collect()
        })
        .unwrap_or_default()
}

/// Every event for one receipt, in lifecycle order, or `None` when it is not a
/// receipt this exporter can describe honestly.
pub fn events_for(obs: &Observation) -> Option<Vec<Value>> {
    if obs.source.0 != "exec" {
        return None;
    }
    let receipt_id = obs.subject.strip_prefix("receipt:")?;
    let terminal = receipt(receipt_id, field(&obs.body, "verdict").unwrap_or(""))?;
    Some(vec![
        event(obs, receipt_id, "START"),
        event(obs, receipt_id, terminal),
    ])
}

/// Every run in the log, as one `START` and one terminal event, in log order.
pub fn events(observations: &[Observation]) -> Vec<Value> {
    observations
        .iter()
        .filter_map(events_for)
        .flatten()
        .collect()
}

/// Receipt-shaped observations the exporter could not describe. Counted, never
/// dropped silently: a shorter export must not look like a clean one.
pub fn rejected(observations: &[Observation]) -> usize {
    observations
        .iter()
        .filter(|o| o.source.0 == "exec" && o.subject.starts_with("receipt:"))
        .filter(|o| events_for(o).is_none())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt_obs(verdict: &str, exit: &str) -> Observation {
        Observation::new("exec", "receipt:abc123").with_body(format!(
            "executor=local target=box verdict={verdict} exit={exit}"
        ))
    }

    #[test]
    fn a_passing_receipt_is_a_complete_run() {
        let events = events_for(&receipt_obs("pass", "Some(0)")).expect("a receipt exports");
        let types: Vec<&str> = events
            .iter()
            .map(|e| e["eventType"].as_str().unwrap())
            .collect();
        assert_eq!(types, ["START", "COMPLETE"]);
        assert_eq!(events[1]["job"]["namespace"], "physis");
        assert_eq!(events[0]["run"]["runId"], events[1]["run"]["runId"]);
    }

    #[test]
    fn a_failing_receipt_is_a_failed_run_not_a_missing_one() {
        let events = events_for(&receipt_obs("fail", "Some(1)")).expect("a receipt exports");
        assert_eq!(events[1]["eventType"], "FAIL");
        assert_eq!(
            events[1]["run"]["facets"]["physis_receipt"]["exit"],
            "Some(1)"
        );
    }

    #[test]
    fn the_same_receipt_always_gets_the_same_run_id() {
        assert_eq!(run_uuid("abc123"), run_uuid("abc123"));
        assert_ne!(run_uuid("abc123"), run_uuid("abc124"));
        let id = run_uuid("abc123");
        assert_eq!(&id[14..15], "8", "version nibble: {id}");
        assert!(
            matches!(&id[19..20], "8" | "9" | "a" | "b"),
            "variant: {id}"
        );
    }

    #[test]
    fn no_dataset_is_invented() {
        let events = events_for(&receipt_obs("pass", "Some(0)")).unwrap();
        assert_eq!(events[0]["inputs"], json!([]));
        assert_eq!(events[0]["outputs"], json!([]));
    }

    #[test]
    fn a_traced_receipt_exports_its_file_datasets() {
        let mut obs = receipt_obs("pass", "Some(0)");
        obs = obs
            .prop("traced", "strace")
            .prop("read_paths", r#"["in.txt","src/lib.rs"]"#)
            .prop("write_paths", r#"["out.txt"]"#);
        let events = events_for(&obs).expect("a receipt exports");
        assert_eq!(
            events[0]["inputs"],
            json!([
                {"namespace": "file", "name": "in.txt", "facets": {}},
                {"namespace": "file", "name": "src/lib.rs", "facets": {}}
            ])
        );
        assert_eq!(
            events[0]["outputs"],
            json!([
                {"namespace": "file", "name": "out.txt", "facets": {}}
            ])
        );
        assert_eq!(
            events[0]["run"]["facets"]["physis_receipt"]["traced"],
            "strace"
        );
    }

    #[test]
    fn an_untraced_receipt_says_so_and_stays_empty() {
        let obs = receipt_obs("pass", "Some(0)").prop("traced", "off");
        let events = events_for(&obs).expect("a receipt exports");
        assert_eq!(events[0]["inputs"], json!([]));
        assert_eq!(events[0]["outputs"], json!([]));
        assert_eq!(
            events[0]["run"]["facets"]["physis_receipt"]["traced"],
            "off"
        );
    }

    #[test]
    fn a_malformed_path_array_is_lost_not_invented() {
        let obs = receipt_obs("pass", "Some(0)")
            .prop("traced", "strace")
            .prop("read_paths", "not-json");
        let events = events_for(&obs).expect("a receipt exports");
        assert_eq!(events[0]["inputs"], json!([]));
    }

    #[test]
    fn a_non_receipt_observation_is_skipped() {
        let other = Observation::new("exec", "stdout").with_body("hello");
        assert!(events_for(&other).is_none());
        let fs = Observation::new("fs", "receipt:x").with_body("");
        assert!(events_for(&fs).is_none());
    }

    #[test]
    fn an_unmappable_receipt_is_rejected_not_exported_as_other() {
        let empty = Observation::new("exec", "receipt:").with_body("verdict=pass");
        assert!(events_for(&empty).is_none());
        let unknown = Observation::new("exec", "receipt:x").with_body("verdict=mystery");
        assert!(events_for(&unknown).is_none());
        assert_eq!(rejected(&[empty, unknown]), 2);
    }

    #[test]
    fn the_facet_schema_is_versioned_not_a_branch() {
        let url = facet_schema_url();
        assert!(url.contains("/blob/v"), "{url}");
        assert!(!url.contains("/main/"), "{url}");
    }
}
