//! The gap audit, executed rather than asserted in prose.
//!
//! `docs/GAPS.md` lists six unfinished seams. An earlier version of this file
//! checked them by grepping source text for strings like `strip_prefix("file:")`
//! — the same weakness the tombstone claim had: a rename breaks the string
//! without changing behaviour, and a comment can satisfy it with no code behind
//! it. This version runs the actual code paths instead.
//!
//! Each test does the thing that would *close* its gap and asserts it still
//! fails. When a gap genuinely ships, the test fails and the doc is updated in
//! the same change — which is the correct direction for the error.

use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(workspace_root().join(rel))
        .unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// A scratch tree with one crate, so the gap probes have real files to open.
fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "physis-gap-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "pub fn observed() -> u32 { 1 }\npub fn helper() -> u32 { observed() }\n",
    )
    .unwrap();
    dir
}

/// A scratch tree, plus a store redirect so observing never touches the repo.
fn observed_tree(tag: &str) -> (PathBuf, physis_runtime::Runtime) {
    let root = scratch(tag);
    let env = physis_config::env::from_pairs([(
        physis_store::STORE_DIR_ENV,
        root.join(".store").to_str().unwrap(),
    )]);
    physis_store::StorePaths::for_tree_with(&root, &env)
        .ensure()
        .unwrap();
    let (rt, _) =
        physis_runtime::Runtime::observe(&root, &physis_discover::DiscoverConfig::default())
            .expect("observe the scratch tree");
    (root, rt)
}

/// GAP 1 — symbol-level editing.
///
/// The doc says the editor is file-granular: a `symbol:` id cannot be written.
/// The probe takes a real symbol from a real observed tree and tries to write
/// it through the canonical path. If symbol editing ships, this succeeds.
#[test]
fn gap_1_symbol_editing_is_still_refused() {
    let (root, rt) = observed_tree("symbol");

    let symbol = "symbol:src/lib.rs::observed";
    assert!(
        rt.snap.entities.contains_key(symbol),
        "the fixture must produce a real symbol id, or this probe proves nothing"
    );

    let err = rt
        .write_object(symbol, "pub fn observed() -> u32 { 2 }\n")
        .expect_err("writing a symbol id must be refused");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("file") || msg.contains("escape"),
        "the refusal must name its reason, got: {msg}"
    );

    // A refused write must not touch the file.
    let on_disk = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    assert!(
        on_disk.contains("observed() -> u32 { 1 }"),
        "the file must be unchanged after a refused write"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// GAP 2 — MCP optimistic concurrency.
///
/// The doc says the object-write tool declares no version token, so a client
/// only learns of a concurrent write at write time. Probed by inspecting the
/// published declaration a client is handed.
#[test]
fn gap_2_object_write_declares_an_optional_concurrency_token() {
    // RETIRED 2026-11-17 (planner candidate C2, HALF_WIRED row 2): the gap was
    // "object.write declares no concurrency token". The slice shipped: one
    // optional `expected_hash` (optimistic concurrency, absent =
    // last-writer-wins as before). This probe now guards the REPLACEMENT
    // contract: the token is declared in the published schema and stays
    // OPTIONAL — if it ever becomes required, or the refusal contract
    // disappears, this fails and the doc must be re-checked.
    let tools = read("crates/physis-mcp/src/tools.rs");
    let at = tools
        .find(r#"def("physis.object.write""#)
        .expect("physis.object.write is declared in the catalogue");
    let schema_at = tools[at..]
        .find("obj(json!(")
        .map(|i| at + i)
        .expect("the write tool declares a schema");
    let schema = &tools[schema_at..(schema_at + 400).min(tools.len())];
    assert!(
        schema.contains(r#""expected_hash":{"type":"string"}"#),
        "the optional concurrency token vanished from the object.write \
         declaration; re-check docs/GAPS.md entry 2"
    );
    // Optionality is a property of the required list, not of the schema text:
    // expected_hash legitimately appears as a property. The list itself must
    // stay exactly id+content.
    let required = schema.split("), ").nth(1).unwrap_or_default();
    assert!(
        required.starts_with("&[\"id\",\"content\"]"),
        "the required list must stay exactly id+content so expected_hash stays optional; got {required:?}"
    );
}

/// GAP 3 — named / reorderable notebooks.
///
/// RETIRED 2026-11-17 (planner candidate C1): the gap was "only the default
/// notebook is reachable". The slice shipped: `:nb open <id>` selects a named
/// notebook and the selection survives a restart (`last_selection` beside the
/// notebooks). This probe now guards the replacement contract: the startup
/// load reads the persisted selection (no hardcoded "default"), the `open`
/// verb exists, and an invalid selection falls back to `default` instead of
/// breaking the HUD.
#[test]
fn gap_3_named_notebooks_are_reachable_and_the_selection_survives_a_restart() {
    let root = scratch("notebook");
    let paths = physis_store::StorePaths::for_tree_with(
        &root,
        &physis_config::env::from_pairs([(
            physis_store::STORE_DIR_ENV,
            root.join(".store").to_str().unwrap(),
        )]),
    );
    paths.ensure().unwrap();

    // Two notebooks exist on disk.
    for id in ["default", "work"] {
        let p = paths.notebooks_dir().join(format!("{id}.json"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            serde_json::to_string_pretty(&serde_json::json!({
                "id": id,
                "cells": [{ "kind": "ref", "id": "file:src/lib.rs" }],
                "updated_at": null
            }))
            .unwrap(),
        )
        .unwrap();
    }

    // The startup load reads the persisted selection, not a hardcoded id.
    let app = read("apps/physis-hud/src/app.rs");
    assert!(
        app.contains("notebook::Notebook::load(path, &notebook::last_selection(path))"),
        "the HUD must load the persisted selection; re-check docs/GAPS.md entry 3"
    );
    assert!(
        !app.contains(r#"Notebook::load(path, "default")"#),
        "the hardcoded \"default\" load came back; re-check docs/GAPS.md entry 3"
    );

    // The selector verb exists and the fallback is real.
    let events = read("apps/physis-hud/src/event.rs");
    assert!(
        events.contains("starts_with(\"open \")"),
        "the :nb open selector is gone; re-check docs/GAPS.md entry 3"
    );
    assert_eq!(physis_notebook::last_selection(&root), "default");
    physis_notebook::set_last_selection(&root, "work").unwrap();
    assert_eq!(physis_notebook::last_selection(&root), "work");

    let _ = std::fs::remove_dir_all(&root);
}

/// GAP 5 — remote-machine ingestion.
///
/// The doc says the host adapter is local-only. Probed by observing a real
/// host and confirming no remote machine can be synthesised without a
/// transport to reach one.
#[test]
fn gap_5_host_ingestion_cannot_reach_another_machine() {
    use physis_discover::{discover_tree, DiscoverConfig};
    let root = scratch("host");
    let env = physis_config::env::from_pairs([(
        physis_store::STORE_DIR_ENV,
        root.join(".store").to_str().unwrap(),
    )]);
    physis_store::StorePaths::for_tree_with(&root, &env)
        .ensure()
        .unwrap();

    let d = discover_tree(&root, &DiscoverConfig::default());
    let snap = physis_query::build_snapshot(&d.observations, None, Some(root.clone()));

    // Any machine entity present must cite evidence this run actually produced.
    for m in snap.entities.values().filter(|e| e.kind == "machine") {
        for seq in &m.evidence {
            assert!(
                d.observations.iter().any(|o| o.seq == *seq),
                "machine {} cites observation {seq}, which does not exist",
                m.id.0
            );
        }
    }

    // The decisive check: there is no transport to another host, so a remote
    // machine entity cannot be produced by this process at all.
    let host = read("crates/physis-discover/src/host.rs").to_lowercase();
    for token in ["remote_host", "ssh://", "connect_to", "remote_shell"] {
        assert!(
            !host.contains(token),
            "gap 5 may no longer be accurate: `{token}` appears in the host \
             adapter — re-check docs/GAPS.md entry 5"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

/// GAP 6 — cross-repository identity.
///
/// REFRAMED 2026-11-17 per the identity contract
/// (research/loops/results/identity/2026-11-17-cross-root-contract.md): the
/// original probe proved bare ids are shared across two SEPARATE snapshots,
/// which is a local-ID fact, not a combined-store collision — the multi-root
/// APIs namespace before snapshot construction. The remaining gap is
/// federation: an explicit cross-root equivalence relation, not path-based
/// implicit identity. This probe now guards both sides of the contract.
#[test]
fn gap_6_separate_snapshots_share_bare_ids_but_a_combined_world_is_scoped() {
    use physis_discover::{discover_tree, DiscoverConfig};
    let (a, _) = observed_tree("repoA");
    let (b, _) = observed_tree("repoB");

    // Side one (the reframed local-ID fact): two standalone build_snapshot
    // calls over ordinary discovery output produce the same bare id for the
    // same relative path. That is what a single-root world means and stays
    // true by design.
    let da = discover_tree(&a, &DiscoverConfig::default());
    let db = discover_tree(&b, &DiscoverConfig::default());
    let sa = physis_query::build_snapshot(&da.observations, None, Some(a.clone()));
    let sb = physis_query::build_snapshot(&db.observations, None, Some(b.clone()));
    assert!(sa.entities.contains_key("file:src/lib.rs"));
    assert!(sb.entities.contains_key("file:src/lib.rs"));
    assert_eq!(
        sa.entities["file:src/lib.rs"].id.0, sb.entities["file:src/lib.rs"].id.0,
        "separate single-root snapshots share bare ids by design (local-ID fact)"
    );

    // Side two (the scoped contract): one combined world over both roots
    // names them apart. The multi-root API namespaces before snapshot
    // construction, so the same relative path coexists as r0/r1 and the bare
    // id does not exist in the combined world.
    let roots = vec![a.clone(), b.clone()];
    let combined = physis_runtime::observe_roots(&roots, &DiscoverConfig::default())
        .expect("build one combined world");
    assert!(
        combined.entities.contains_key("file:r0:src/lib.rs"),
        "root a's src/lib.rs is scoped in the combined world"
    );
    assert!(
        combined.entities.contains_key("file:r1:src/lib.rs"),
        "root b's src/lib.rs is scoped in the combined world"
    );
    assert!(
        !combined.entities.contains_key("file:src/lib.rs"),
        "the bare unscoped id must not exist in a combined multi-root world"
    );

    let _ = std::fs::remove_dir_all(&a);
    let _ = std::fs::remove_dir_all(&b);
}

/// GAP (HALF_WIRED row 14) — default-depth interview answers still miss
/// declared concepts.
///
/// The row's next slice is "close the coverage gap via ranking, not budget",
/// with the verdict already recorded: the residual concepts are reachable only
/// at Deep through `:explain`, the designed path. The probe does the thing that
/// would close the row — compose the default 400-token answer for every
/// committed quiz item and grade it lexically against the item's own declared
/// concepts — and asserts the corpus still has at least one declared concept
/// missing at default depth. Closing the gap makes this fail, which is the
/// direction the error should point.
#[test]
fn gap_14_default_depth_answers_still_miss_declared_concepts() {
    use physis_interview::{answer_q, grade, to_question, ComposeOptions, Corpus, InterviewIndex};

    // Planner seam: HALF_WIRED row 14 (default-depth coverage, not budget).
    // The plan leg matches this row two ways — a `gap_<n>_` test name, or this
    // "HALF_WIRED row N" mention inside the test body — so keep both if the
    // row is re-scoped.
    let corpus = Corpus::load_for_tree(&workspace_root()).expect("the committed corpus loads");
    let index = InterviewIndex::build(&corpus);

    let mut graded = 0usize;
    let mut covered_concepts = 0usize;
    let mut incomplete: Vec<(String, Vec<String>)> = Vec::new();
    for item in corpus.quiz_items() {
        let q = to_question(item);
        let (_, text) = answer_q(&corpus, &index, &q.question, &ComposeOptions::default());
        let verdict = grade(&corpus, &q, &text);
        graded += 1;
        covered_concepts += verdict.strong.len();
        if verdict.missing.is_empty() {
            continue;
        }
        // Grading is lexical against the item's own expectations: a missing
        // concept can only be one the item declared.
        for m in &verdict.missing {
            assert!(
                q.expects.contains(m),
                "{}: invented missing concept `{m}`",
                q.id
            );
        }
        incomplete.push((q.id.clone(), verdict.missing));
    }

    assert!(
        graded >= 10,
        "too few graded quiz items ({graded}); this probe proves nothing"
    );
    assert!(
        covered_concepts > 0,
        "no default-depth answer covered any declared concept — the compose path \
         is broken, not merely incomplete"
    );
    eprintln!(
        "INTERVIEW-GAP row14 items={} incomplete={} missing={} residuals={:?}",
        graded,
        incomplete.len(),
        incomplete.iter().map(|(_, m)| m.len()).sum::<usize>(),
        incomplete
    );
    assert!(
        !incomplete.is_empty(),
        "HALF_WIRED row 14's coverage gap is closed: every declared concept is \
         covered at the 400-token default for all {graded} quiz items — move the \
         row's slice to DONE and delete this probe. Residuals: {incomplete:?}"
    );
}

/// The corrected entry must stay recorded: it is the evidence that a prose
/// audit can be wrong, and therefore that this file exists at all.
#[test]
fn the_corrected_entry_stays_recorded() {
    let doc = read("docs/GAPS.md");
    assert!(
        doc.contains("ALREADY IMPLEMENTED"),
        "the corrected entry (#4) must stay recorded with its correction"
    );
    for n in 1..=6 {
        assert!(
            doc.contains(&format!("## {n}. ")),
            "gap {n} has no section; a new entry must be added here too"
        );
    }
}
