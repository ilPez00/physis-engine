//! V1b S5 — the Veneto walk becomes a real write path.
//!
//! On a temp copy of the committed veneto world: preview the C3 retraction with
//! its casefile, authorize the exact digest, append the record, verify the
//! world did not change, then revoke and verify the rows return. Emits a
//! receipt when `PHYSIS_VENETO_WRITE_RECEIPT` is set.
//!
//! Gate: cargo test -p physis-mcp --test veneto_retraction_write

use std::path::PathBuf;

use serde_json::{json, Value};

use physis_mcp::Server;

fn fixture_world() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../experiments/2026-1118-veneto-machinery-export-intel/world-fixture")
        .canonicalize()
        .expect("the veneto world fixture exists")
}

fn temp_world_copy() -> (tempdir::Temp, PathBuf) {
    let src = fixture_world().join("observations.jsonl");
    let dir = tempdir::Temp::new("veneto-retraction-write");
    let ws = dir.path().to_path_buf();
    std::fs::create_dir_all(ws.join(".physis-next")).unwrap();
    std::fs::copy(&src, ws.join(".physis-next").join("observations.jsonl"))
        .expect("copy the observation log");
    (dir, ws)
}

const CASE: &str = "experiments/2026-1118-veneto-machinery-export-intel/casefiles/\
                     2026-11-18-veneto-hs8481-valves-opportunity.json";

fn copy_casefile(ws: &std::path::Path) {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(CASE);
    let dst = ws.join(CASE);
    std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
    std::fs::copy(&src, &dst).expect("copy the casefile into the temp workspace");
}

fn call(server: &mut Server, name: &str, args: Value) -> Value {
    let resp = server
        .handle(&json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":name,"arguments":args}
        }))
        .expect("tools/call answers");
    resp["result"].clone()
}

#[test]
fn veneto_world_walks_preview_authorize_append_verify_revoke() {
    let (_keep, ws) = temp_world_copy();
    copy_casefile(&ws);
    let mut server = Server::load(&ws).expect("server loads the copied world");

    let baseline_objects =
        call(&mut server, "physis.object.list", json!({"limit": 200}))["structuredContent"].clone();
    let baseline_obs = server.rt.snap.observations.len();
    assert!(
        baseline_obs >= 40,
        "the veneto world must load: {baseline_obs}"
    );

    // 1. Preview: the read-only half of the write sibling, on the real surface.
    let preview = call(
        &mut server,
        "physis.retract",
        json!({"operation": "retract", "from": 0, "casefile": CASE}),
    );
    assert_eq!(preview["isError"], false, "preview must answer: {preview}");
    let digest = preview["structuredContent"]["digest"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert_eq!(
        digest.len(),
        64,
        "preview returns a sha256 digest: {preview}"
    );
    assert_eq!(preview["structuredContent"]["written"], false);
    let lost = preview["structuredContent"]["lost"]
        .as_array()
        .expect("lost rows");
    assert!(
        lost.iter().any(|r| r["source"] == "claim:C3"),
        "the preview must name claim:C3 as lost: {preview}"
    );
    assert_eq!(
        server.rt.snap.observations.len(),
        baseline_obs,
        "preview appended an observation"
    );

    // 2. A wrong digest is refused and appends nothing.
    let wrong = call(
        &mut server,
        "physis.retract",
        json!({"operation": "retract", "from": 0, "casefile": CASE,
               "record": true, "digest": "a".repeat(64),
               "reason": "walk", "authorized_by": "human:walk"}),
    );
    assert_eq!(wrong["isError"], true, "wrong digest must refuse: {wrong}");
    assert_eq!(server.rt.snap.observations.len(), baseline_obs);

    // 3. Authorize the exact digest and append.
    let written = call(
        &mut server,
        "physis.retract",
        json!({"operation": "retract", "from": 0, "casefile": CASE,
               "record": true, "digest": digest, "reason": "walk withdrawal",
               "authorized_by": "human:walk"}),
    );
    assert_eq!(written["isError"], false, "authorized write: {written}");
    let record = written["structuredContent"]["record"].as_u64().unwrap_or(0);
    assert!(record > 0, "the write returns its record seq: {written}");
    assert_eq!(server.rt.snap.observations.len(), baseline_obs + 1);

    // 4. Verify: the read surface names the record; canonical objects unchanged.
    let decided = call(
        &mut server,
        "physis.tms",
        json!({"from": 0, "casefile": CASE}),
    );
    assert_eq!(
        decided["structuredContent"]["already_retracted"]["record"], record,
        "tms must name the record just written: {decided}"
    );
    let after_objects =
        call(&mut server, "physis.object.list", json!({"limit": 200}))["structuredContent"].clone();
    assert_eq!(
        after_objects, baseline_objects,
        "the retraction record changed canonical objects"
    );

    // 5. Revoke: the record stays in history, the rows return to the fold.
    let revoke_preview = call(
        &mut server,
        "physis.retract",
        json!({"operation": "revoke", "revoke": record}),
    );
    assert_eq!(revoke_preview["structuredContent"]["found"], true);
    let revoked = call(
        &mut server,
        "physis.retract",
        json!({"operation": "revoke", "revoke": record, "record": true,
               "reason": "walk restore", "authorized_by": "human:walk"}),
    );
    assert_eq!(revoked["isError"], false, "revoke: {revoked}");
    let revoke_record = revoked["structuredContent"]["record"].as_u64().unwrap_or(0);
    assert_eq!(server.rt.snap.observations.len(), baseline_obs + 2);
    let live = call(
        &mut server,
        "physis.tms",
        json!({"from": 0, "casefile": CASE}),
    );
    assert!(
        live["structuredContent"].get("already_retracted").is_none(),
        "after revoke the range is live again: {live}"
    );

    if let Ok(path) = std::env::var("PHYSIS_VENETO_WRITE_RECEIPT") {
        let receipt = json!({
            "format": 1,
            "walk": "preview -> authorize -> append -> verify -> revoke",
            "world": "experiments/2026-1118-veneto-machinery-export-intel/world-fixture",
            "casefile": CASE,
            "preview": {
                "digest": digest,
                "lost_edges": lost.iter().map(|r| json!({
                    "source": r["source"],
                    "predicate": r["predicate"],
                    "target": r["target"],
                    "justification": r["justification"]
                })).collect::<Vec<_>>(),
                "written": false
            },
            "wrong_digest": {"refused": true, "appended": 0},
            "retract": {"record": record, "written": true},
            "verify": {"already_retracted_record": record, "objects_unchanged": true},
            "revoke": {"record": revoke_record, "revoked": record, "written": true},
            "observations_before": baseline_obs,
            "observations_after": baseline_obs + 2
        });
        let path = PathBuf::from(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&receipt).unwrap() + "\n",
        )
        .expect("write the receipt");
    }
}

mod tempdir {
    pub struct Temp(std::path::PathBuf);
    impl Temp {
        pub fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static N: AtomicU32 = AtomicU32::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        pub fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
