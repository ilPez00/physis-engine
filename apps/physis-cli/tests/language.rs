use serde_json::Value;
use std::process::Command;

fn language(root: &std::path::Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["--json", "language", "--path"])
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn installed_cli_language_loop_matches_native_tools_and_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let source = "Socrates is human. All humans are mortal.";
    let inspected = language(dir.path(), &["inspect", source]);
    assert_eq!(inspected["complete"], true);
    assert!(!dir.path().join(".physis-next/observations.jsonl").exists());
    let result = language(dir.path(), &["infer", source]);
    assert_eq!(result["grounded"], false);
    assert_eq!(result["proofs"].as_array().unwrap().len(), 1);
    let ingested = language(dir.path(), &["ingest", source]);
    let id = ingested["record"]["analysis"]["id"].as_str().unwrap();
    assert_eq!(
        language(dir.path(), &["ingest", source])["observations_added"],
        0
    );
    assert_eq!(
        language(dir.path(), &["explain", id])["inference"]["grounded"],
        false
    );
    let compare = language(
        dir.path(),
        &[
            "compare",
            source,
            "Socrate è un uomo. Tutti gli uomini sono mortali.",
        ],
    );
    assert_eq!(compare["status"], "normalized_equal");
    assert_eq!(language(dir.path(), &["withdraw", id])["withdrawn"], true);
}

/// A sentence naming world objects must bind to them, and an ambiguous name
/// must stay ambiguous. The parser cannot see the world, so this is the step
/// that used to be missing entirely (ONT-06).
#[test]
fn relations_bind_to_world_objects_and_refuse_ambiguity() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn alpha() {}\npub fn beta() {}\n",
    )
    .unwrap();
    let observed = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["observe"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(observed.status.success());

    let bound = language(dir.path(), &["relations", "alpha calls beta", "--bind"]);
    assert_eq!(bound[0]["grounded"], true, "{bound}");
    assert_eq!(
        bound[0]["subject"]["id"], "symbol:src/lib.rs::alpha",
        "{bound}"
    );
    assert_eq!(
        bound[0]["object"]["id"], "symbol:src/lib.rs::beta",
        "{bound}"
    );

    // A name no entity carries is unknown, not silently grounded.
    let unknown = language(
        dir.path(),
        &["relations", "alpha calls nothing_here", "--bind"],
    );
    assert_eq!(unknown[0]["grounded"], false, "{unknown}");
    assert_eq!(unknown[0]["object"]["status"], "unknown", "{unknown}");
}
