//! WorldLab vertical slice, last step, on the REAL veneto world.
//!
//! The fixture is `experiments/2026-1118-veneto-machinery-export-intel/world-fixture`
//! (51 observations ingested from WorldBank/ISTAT connectors on 2026-11-18; the
//! log is committed there because the ingest cache next to the live world is
//! ignored by git).
//! The test copies it to a temp dir so the repo copy stays read-only, boots a
//! real MCP `Server` against it, takes a baseline truth read, then retracts a
//! bounded seq range with `physis.tms` and checks:
//!
//! 1. the baseline read is non-empty (the test cannot pass on an empty world);
//! 2. the retraction answer echoes the exact range it evaluated and its
//!    counters are self-consistent with the rows it lists;
//! 3. every reported lost/weakened row carries the premise seqs that justified
//!    it — the receipt for "why this conclusion existed" (conditional on such
//!    rows existing; this world ingests connector observations, so derived
//!    rows may legitimately be zero today and the test says so out loud);
//! 4. nothing canonical changed: the object list before and after is
//!    identical, and the world's observation count is unchanged.
//!
//! Gate: cargo test -p physis-mcp --test veneto_retraction

use std::path::PathBuf;

use serde_json::{json, Value};

use physis_mcp::Server;

fn fixture_world() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../experiments/2026-1118-veneto-machinery-export-intel/world-fixture")
        .canonicalize()
        .expect("the veneto world fixture exists")
}

/// Copy only the observation log into a fresh temp dir: the server may write
/// caches next to it, and the fixture itself must stay untouched.
fn temp_world_copy() -> (tempdir::Temp, PathBuf) {
    let src = fixture_world().join("observations.jsonl");
    let dir = tempdir::Temp::new("veneto-retraction");
    let ws = dir.path().to_path_buf();
    std::fs::create_dir_all(ws.join(".physis-next")).unwrap();
    std::fs::copy(&src, ws.join(".physis-next").join("observations.jsonl"))
        .expect("copy the observation log");
    (dir, ws)
}

/// The casefile the walk uses, relative to the repo root: it is copied into
/// the temp workspace because the tool confines a casefile path to the world
/// root.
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

/// Minimal owned temp dir (std-only, deleted on drop).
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

#[test]
fn veneto_world_supports_a_counterfactual_retraction_with_evidence() {
    let (_keep, ws) = temp_world_copy();
    let mut server = Server::load(&ws).expect("server loads the copied world");

    // 0. The world must actually be observed, not an empty shell.
    let observations = server.rt.snap.observations.len();
    assert!(
        observations >= 40,
        "the veneto world must load its observation log (got {observations})"
    );

    // 1. Baseline truth read: non-empty, or the test is vacuous.
    let baseline = call(&mut server, "physis.object.list", json!({"limit": 200}));
    let objects = baseline["structuredContent"]["objects"]
        .as_array()
        .expect("object list is an array");
    assert!(
        !objects.is_empty(),
        "the baseline truth read must produce objects: {baseline}"
    );

    // 2. Retract a bounded range inside the log (seqs 1..=5 exist).
    let tms = call(&mut server, "physis.tms", json!({"from": 1, "to": 5}));
    assert_eq!(tms["isError"], false, "retraction must answer: {tms}");
    let sc = &tms["structuredContent"];
    assert_eq!(sc["from"], 1, "the answer must echo the range: {tms}");
    assert_eq!(sc["to"], 5, "the answer must echo the range: {tms}");

    let lost = sc["lost"].as_array().cloned().unwrap_or_default();
    let weakened = sc["weakened"].as_array().cloned().unwrap_or_default();
    let survived = sc["survived_as_asserted"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let affected = sc["affected"].as_u64().unwrap_or(0) as usize;
    assert_eq!(
        affected,
        lost.len() + weakened.len() + survived.len(),
        "the affected counter must equal the rows it lists: {tms}"
    );

    // 3. Premise honesty: every lost/weakened row names what justified it.
    for row in &lost {
        let j = row["justification"].as_array().cloned().unwrap_or_default();
        assert!(!j.is_empty(), "a lost row must name its premises: {row}");
    }
    for row in &weakened {
        let j = row["justification_before"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            !j.is_empty(),
            "a weakened row must name the premises it rested on: {row}"
        );
    }
    eprintln!(
        "veneto retraction 1..=5: affected={affected} (lost {}, weakened {}, survived {}), \
         retracted_asserted_edges={}, unchanged={}",
        lost.len(),
        weakened.len(),
        survived.len(),
        sc["retracted_asserted_edges"].as_u64().unwrap_or(0),
        sc["unchanged"].as_u64().unwrap_or(0),
    );

    // 4. Counterfactual: the canonical world did not move.
    let after = call(&mut server, "physis.object.list", json!({"limit": 200}));
    assert_eq!(
        after["structuredContent"], baseline["structuredContent"],
        "retraction must not mutate the canonical world"
    );
    assert_eq!(
        server.rt.snap.observations.len(),
        observations,
        "retraction must not add or remove observations"
    );
}

#[test]
fn retracting_the_observation_a_claim_rests_on_reports_the_claim_lost() {
    // The measured gap in RETRACTION-FINDING.md was affected=0: the world had
    // no conclusions. This test closes it — the casefile's claims become
    // derived edges whose only justification is the observation seq, and a
    // retraction of that seq must report the claim LOST with its premise.
    let (_keep, ws) = temp_world_copy();
    let mut server = Server::load(&ws).expect("server loads the copied world");

    let casefile_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(
        "../../experiments/2026-1118-veneto-machinery-export-intel/casefiles/\
         2026-11-18-veneto-hs8481-valves-opportunity.json",
    );
    let casefile = std::fs::read_to_string(&casefile_path).expect("casefile exists");

    let mut snap = (*server.rt.snap).clone();
    let report = physis_query::claims::claims_as_edges(&casefile, &snap).expect("casefile parses");
    assert!(
        report.claims_linked >= 5,
        "the real casefile must link several claims to observations (linked {}, skipped {})",
        report.claims_linked,
        report.skipped.len()
    );
    let edge = report
        .edges
        .iter()
        .find(|e| e.source.0 == "claim:C3")
        .cloned()
        .expect("C3 (Germany GDP 2025) is among the linked claims");
    let premise = edge.provenance[0];
    assert!(
        snap.observations.iter().any(|o| o.seq == premise),
        "the claim's premise seq must exist in the world"
    );
    snap.edges.extend(report.edges);
    server.rt.snap = std::sync::Arc::new(snap);

    let before = call(
        &mut server,
        "physis.tms",
        json!({"from": premise, "to": premise}),
    );
    assert_eq!(before["isError"], false, "{before}");
    let lost = before["structuredContent"]["lost"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let claim_row = lost
        .iter()
        .find(|r| r["source"].as_str() == Some("claim:C3"))
        .unwrap_or_else(|| {
            panic!("claim C3 must be reported lost when seq {premise} is retracted: {before}")
        });
    assert_eq!(
        claim_row["justification"],
        json!([premise]),
        "the lost claim must name the observation it rested on: {claim_row}"
    );

    // Counterfactual: the canonical world did not move.
    assert_eq!(
        server.rt.snap.observations.len(),
        51,
        "retraction must not touch the world"
    );
}

/// The V1 walkthrough through the PRODUCT surface, not an in-test injection:
/// a client opens the world, asks `physis.tms` for a retraction with the real
/// casefile attached, and reads which claim rested on the retracted seq.
#[test]
fn the_tms_tool_walks_a_casefile_claim_to_lost_with_its_premise() {
    let (_keep, ws) = temp_world_copy();
    copy_casefile(&ws);

    let mut server = Server::load(&ws).expect("server loads the copied world");
    let observations = server.rt.snap.observations.len();
    let baseline = call(&mut server, "physis.object.list", json!({"limit": 200}));

    // Select the premise from the world itself: the German GDP observation the
    // casefile's claim C3 names. A hard-coded seq would pass on today's log
    // and lie about tomorrow's.
    let premise = server
        .rt
        .snap
        .observations
        .iter()
        .find(|o| o.subject.contains(":macro:DEU:NY.GDP.MKTP.CD"))
        .map(|o| o.seq)
        .expect("the veneto world carries Germany's GDP observation");

    let tms = call(
        &mut server,
        "physis.tms",
        json!({"from": premise, "to": premise, "casefile": CASE}),
    );
    assert_eq!(tms["isError"], false, "the walkthrough must answer: {tms}");
    let sc = &tms["structuredContent"];

    assert_eq!(sc["claims"]["casefile"], CASE, "{tms}");
    let linked = sc["claims"]["claims_linked"].as_u64().unwrap_or(0);
    assert!(
        linked >= 5,
        "the real casefile must link several claims through the tool: {tms}"
    );

    let lost = sc["lost"].as_array().cloned().unwrap_or_default();
    let c3 = lost
        .iter()
        .find(|r| r["source"] == "claim:C3")
        .unwrap_or_else(|| panic!("claim C3 must be reported LOST: {tms}"));
    assert_eq!(
        c3["justification"],
        json!([premise]),
        "the lost claim must name the retracted observation: {tms}"
    );

    // The human-readable answer carries the chain, not only the JSON.
    let text = tms["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        text.contains("claim:C3"),
        "text must name the claim: {text}"
    );
    assert!(
        text.contains(&format!("via seq [{premise}]")),
        "text must name the premise: {text}"
    );

    // Counterfactual: linking and retracting moved nothing.
    let after = call(&mut server, "physis.object.list", json!({"limit": 200}));
    assert_eq!(
        after["structuredContent"], baseline["structuredContent"],
        "the walkthrough must not mutate the canonical world"
    );
    assert_eq!(server.rt.snap.observations.len(), observations);

    eprintln!(
        "veneto casefile walk: retract {premise}..={premise} — claims linked {linked}, \
         claim:C3 lost with justification [{premise}], canonical world unchanged"
    );

    // The receipt is EMITTED by the run, never hand-written: with
    // PHYSIS_VENETO_RECEIPT set, the exact structured answer the tool returned
    // (and the text a user reads) lands at that path.
    if let Ok(out) = std::env::var("PHYSIS_VENETO_RECEIPT") {
        let receipt = json!({
            "kind": "worldlab-evidence-walk",
            "world": "experiments/2026-1118-veneto-machinery-export-intel/world-fixture/observations.jsonl",
            "casefile": CASE,
            "retraction": {"from": premise, "to": premise},
            "claims": sc["claims"].clone(),
            "affected": sc["affected"].clone(),
            "lost": sc["lost"].clone(),
            "weakened": sc["weakened"].clone(),
            "survived_as_asserted": sc["survived_as_asserted"].clone(),
            "unchanged": sc["unchanged"].clone(),
            "retracted_asserted_edges": sc["retracted_asserted_edges"].clone(),
            "canonical_world_unchanged": true,
            "answer_text": tms["content"][0]["text"].clone(),
        });
        std::fs::write(
            &out,
            serde_json::to_string_pretty(&receipt).expect("receipt serialises"),
        )
        .unwrap_or_else(|e| panic!("write receipt {out}: {e}"));
    }
}

/// A casefile path may not escape the workspace and a missing file is a typed
/// refusal, not a silent empty answer.
#[test]
fn the_tms_tool_refuses_a_casefile_it_cannot_confine_or_read() {
    let (_keep, ws) = temp_world_copy();
    let mut server = Server::load(&ws).expect("server loads the copied world");

    let escape = call(
        &mut server,
        "physis.tms",
        json!({"from": 1, "to": 1, "casefile": "../../etc/passwd"}),
    );
    assert_eq!(
        escape["isError"], true,
        "a casefile outside the workspace must be refused: {escape}"
    );

    let missing = call(
        &mut server,
        "physis.tms",
        json!({"from": 1, "to": 1, "casefile": "no-such-casefile.json"}),
    );
    assert_eq!(
        missing["isError"], true,
        "an unreadable casefile must be refused: {missing}"
    );
}

/// V1c: the casefile's trade claims rest on Comext observations, and a
/// retraction of one export row must report the *trade* claim lost — the
/// case's actual subject, not only its macro context. The 20 single-year
/// claims link; the 3 multi-year derived metrics are skipped with a reason,
/// because no single observation justifies a CAGR.
#[test]
fn retracting_a_comext_trade_observation_reports_the_trade_claim_lost() {
    let (_keep, ws) = temp_world_copy();
    copy_casefile(&ws);
    let mut server = Server::load(&ws).expect("server loads the copied world");
    let observations = server.rt.snap.observations.len();
    let baseline = call(&mut server, "physis.object.list", json!({"limit": 200}));

    // Select the premise from the world: Italy -> US, HS 8481, 2022.
    let premise = server
        .rt
        .snap
        .observations
        .iter()
        .find(|o| {
            o.props.get("reporter").is_some_and(|v| v == "IT")
                && o.props.get("partner").is_some_and(|v| v == "US")
                && o.props.get("product").is_some_and(|v| v == "8481")
                && o.props.get("period").is_some_and(|v| v == "2022")
        })
        .map(|o| o.seq)
        .expect("the veneto world carries Italy->US 2022 exports");

    let tms = call(
        &mut server,
        "physis.tms",
        json!({"from": premise, "to": premise, "casefile": CASE}),
    );
    assert_eq!(tms["isError"], false, "{tms}");
    let sc = &tms["structuredContent"];
    assert_eq!(
        sc["claims"]["claims_linked"], 20,
        "every single-year claim must link: {tms}"
    );
    assert_eq!(sc["claims"]["claims_seen"], 23, "{tms}");
    let skipped = sc["claims"]["skipped"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        skipped.len(),
        3,
        "only the three CAGR claims may skip: {tms}"
    );
    for row in &skipped {
        let why = row["why"].as_str().unwrap_or("");
        assert!(
            why.contains("no single observation"),
            "a skipped derived metric must say why: {row}"
        );
    }

    let lost = sc["lost"].as_array().cloned().unwrap_or_default();
    let c9 = lost
        .iter()
        .find(|r| r["source"] == "claim:C9")
        .unwrap_or_else(|| panic!("claim:C9 (IT->US 2022 exports) must be LOST: {tms}"));
    assert_eq!(
        c9["justification"],
        json!([premise]),
        "the lost trade claim must name the export observation: {c9}"
    );
    let text = tms["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        text.contains("claim:C9"),
        "text must name the claim: {text}"
    );
    assert!(
        text.contains(&format!("via seq [{premise}]")) || text.contains(&format!("seq {premise}")),
        "text must name the premise: {text}"
    );

    // Counterfactual: the canonical world did not move.
    let after = call(&mut server, "physis.object.list", json!({"limit": 200}));
    assert_eq!(
        after["structuredContent"], baseline["structuredContent"],
        "the walkthrough must not mutate the canonical world"
    );
    assert_eq!(server.rt.snap.observations.len(), observations);

    eprintln!(
        "veneto trade walk: retract {premise}..={premise} — {} of {} claims linked, \
         claim:C9 LOST with justification [{premise}], {} skipped (derived ranges), \
         canonical world unchanged",
        sc["claims"]["claims_linked"],
        sc["claims"]["claims_seen"],
        skipped.len()
    );

    // Emitted by the run, never hand-written.
    if let Ok(out) = std::env::var("PHYSIS_VENETO_TRADE_RECEIPT") {
        let receipt = json!({
            "kind": "worldlab-trade-retraction-walk",
            "world": "experiments/2026-1118-veneto-machinery-export-intel/world-fixture/observations.jsonl",
            "casefile": CASE,
            "retraction": {"from": premise, "to": premise},
            "premise_props": server
                .rt
                .snap
                .observations
                .iter()
                .find(|o| o.seq == premise)
                .map(|o| o.props.clone()),
            "claims": sc["claims"].clone(),
            "affected": sc["affected"].clone(),
            "lost": sc["lost"].clone(),
            "weakened": sc["weakened"].clone(),
            "survived_as_asserted": sc["survived_as_asserted"].clone(),
            "unchanged": sc["unchanged"].clone(),
            "canonical_world_unchanged": true,
            "answer_text": tms["content"][0]["text"].clone(),
        });
        std::fs::write(
            &out,
            serde_json::to_string_pretty(&receipt).expect("receipt serialises"),
        )
        .unwrap_or_else(|e| panic!("write receipt {out}: {e}"));
    }
}

/// V1b S2: the product surface distinguishes "nothing cites this range" from
/// "this range was already decided". The write goes through the runtime, the
/// world is reloaded the way a new client sees it, and `physis.tms` must name
/// the record — an `affected=0` there would invite a second authorization for
/// a write the log already holds.
#[test]
fn veneto_world_reports_a_range_it_has_already_retracted() {
    use physis_runtime::retraction::RetractionRequest;

    let (_keep, ws) = temp_world_copy();
    let server = Server::load(&ws).expect("server loads the copied world");
    let last = server
        .rt
        .snap
        .observations
        .iter()
        .map(|o| o.seq)
        .max()
        .expect("the veneto world has observations");
    let (from, to) = (last - 2, last);

    let mut request = RetractionRequest {
        from,
        to,
        digest: String::new(),
        claims: Vec::new(),
        reason: "veneto already-retracted surface probe".into(),
        walk: None,
        casefile: None,
        authorized_by: "actor:test".into(),
    };
    request.digest = server
        .rt
        .retraction_digest(&request)
        .expect("the preview computes a digest");
    let record = server
        .rt
        .retract(&request)
        .expect("the authorized retraction is appended");

    // A fresh load is the contract: the world is a fold of the log, so the
    // record becomes visible only through the loader.
    let mut server = Server::load(&ws).expect("server reloads the appended world");
    assert_eq!(
        server.rt.snap.retracted,
        vec![physis_query::engine::RetractionRange {
            record: record.seq,
            from,
            to
        }],
        "the reloaded world must carry the live retraction"
    );

    let tms = call(&mut server, "physis.tms", json!({"from": from, "to": to}));
    assert_eq!(tms["isError"], false, "the surface must answer: {tms}");
    let sc = &tms["structuredContent"];
    assert_eq!(
        sc["already_retracted"]["record"],
        json!(record.seq),
        "the answer must name the record that decided the range: {tms}"
    );
    assert_eq!(sc["from"], from, "the answer still echoes the range: {tms}");
    assert_eq!(sc["to"], to, "the answer still echoes the range: {tms}");
    assert_eq!(
        sc["affected"], 0,
        "a decided range classifies nothing: {tms}"
    );
    let text = tms["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        text.contains("ALREADY RETRACTED"),
        "the text must not present a decided range as a counterfactual: {text}"
    );

    // The write is not re-authorized: the second refusal names the record.
    let again = server.rt.retract(&request).expect_err("already retracted");
    let why = format!("{again:#}");
    assert!(
        why.contains(&format!("record seq {}", record.seq)),
        "the refusal must name the record, got: {why}"
    );

    // And a neighbouring range the record does not cover stays a
    // counterfactual, so the field is a fact about the range, not a mode.
    let live = call(&mut server, "physis.tms", json!({"from": 0, "to": 0}));
    assert_eq!(live["isError"], false, "{live}");
    assert!(
        live["structuredContent"].get("already_retracted").is_none(),
        "a live range must not carry the field: {live}"
    );
    assert_eq!(
        server.rt.snap.observations.len(),
        52,
        "the log keeps both rows"
    );
}
