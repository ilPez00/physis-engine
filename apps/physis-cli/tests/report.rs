//! Claims report acceptance: `physis report` is the delivery artifact of
//! an audit, so it is tested through the binary on a real fixture rather
//! than only through the renderer. Proves the three things a client relies
//! on: the exit code mirrors `gate`, two runs over the same world and
//! claims are byte-identical, and the JSON capsule's `report_sha256`
//! matches the Markdown it was written beside.

use std::path::Path;
use std::process::Command;

use sha2::{Digest, Sha256};

fn physis() -> Command {
    Command::new(env!("CARGO_BIN_EXE_physis"))
}

fn fixture(src: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("fixture dir");
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), src).unwrap();
    let out = physis()
        .arg("observe")
        .arg(dir.path())
        .output()
        .expect("physis observe");
    assert!(
        out.status.success(),
        "fixture observe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    dir
}

fn run(root: &Path, args: &[&str]) -> (String, String, i32) {
    let out = physis()
        .args(args)
        .arg("--path")
        .arg(root)
        .output()
        .expect("physis report");
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        out.status.code().unwrap_or(-1),
    )
}

fn sha256(path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(std::fs::read(path).unwrap());
    format!("{:x}", hasher.finalize())
}

const VERIFIED: &str = "symbol:src/lib.rs::alpha CALLS symbol:src/lib.rs::beta";
const NO_EVIDENCE: &str = "symbol:src/lib.rs::alpha CALLS symbol:src/lib.rs::gamma";

#[test]
fn report_exit_mirrors_gate_and_the_capsule_hashes_the_markdown() {
    let world = fixture("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let root = world.path();
    let claims = root.join("demo.claims");
    std::fs::write(&claims, format!("{VERIFIED}\n")).unwrap();

    let (stdout, stderr, code) = run(root, &["report", claims.to_str().unwrap()]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let report = root.join("demo.report.md");
    let capsule = root.join("demo.report.json");
    assert!(report.exists(), "{stdout}");
    assert!(capsule.exists(), "{stdout}");
    assert!(
        stdout.contains(&format!("REPORT: {}", report.display())),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("CAPSULE: {}", capsule.display())),
        "{stdout}"
    );

    let markdown = std::fs::read_to_string(&report).unwrap();
    assert!(markdown.contains("| 1 |"), "{markdown}");
    assert!(markdown.contains("VERIFIED"), "{markdown}");
    assert!(
        markdown.contains("(#"),
        "a verdict must cite its observation: {markdown}"
    );

    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&capsule).unwrap()).unwrap();
    assert_eq!(json["format"], "physis-claims-report@1");
    assert!(!json["engine"].as_str().unwrap_or("").is_empty());
    assert_eq!(json["summary"]["total"], 1);
    assert_eq!(json["summary"]["verified"], 1);
    assert_eq!(json["summary"]["exit"], 0);
    assert_eq!(json["claims"][0]["state"], "verified");
    assert_eq!(
        json["report_sha256"].as_str().unwrap(),
        sha256(&report),
        "the capsule must vouch for the exact Markdown written beside it"
    );

    // Absence is a verdict, not a refutation: one unknown claim moves the
    // exit code to 2 and puts the claim under Unknowns, still recording it.
    std::fs::write(&claims, format!("{VERIFIED}\n{NO_EVIDENCE}\n")).unwrap();
    let (stdout, stderr, code) = run(root, &["report", claims.to_str().unwrap()]);
    assert_eq!(code, 2, "stdout={stdout} stderr={stderr}");
    let markdown = std::fs::read_to_string(&report).unwrap();
    assert!(markdown.contains("NO EVIDENCE"), "{markdown}");
    assert!(markdown.contains("not a refutation"), "{markdown}");
}

#[test]
fn two_runs_over_an_unchanged_world_are_byte_identical() {
    let world = fixture("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let root = world.path();
    let claims = root.join("stable.claims");
    std::fs::write(&claims, format!("{VERIFIED}\n{NO_EVIDENCE}\n")).unwrap();

    let (_, first_err, first_code) = run(root, &["report", claims.to_str().unwrap()]);
    let first_md = std::fs::read(root.join("stable.report.md")).unwrap();
    let first_json = std::fs::read(root.join("stable.report.json")).unwrap();

    let (_, second_err, second_code) = run(root, &["report", claims.to_str().unwrap()]);
    assert_eq!(first_code, 2, "{first_err}");
    assert_eq!(first_code, second_code, "{second_err}");
    assert_eq!(
        first_md,
        std::fs::read(root.join("stable.report.md")).unwrap(),
        "the same world and claims must render the same report"
    );
    assert_eq!(
        first_json,
        std::fs::read(root.join("stable.report.json")).unwrap(),
        "the capsule must be stable too, or a client cannot diff two audits"
    );
}

#[test]
fn explicit_out_puts_the_capsule_beside_it() {
    let world = fixture("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let root = world.path();
    let claims = root.join("c.claims");
    std::fs::write(&claims, format!("{VERIFIED}\n")).unwrap();
    let out = root.join("audit/report.md");
    std::fs::create_dir_all(root.join("audit")).unwrap();

    let (_stdout, stderr, code) = run(
        root,
        &[
            "report",
            claims.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(out.exists());
    let capsule = root.join("audit/report.json");
    assert!(
        capsule.exists(),
        "capsule must follow --out, not the claims file"
    );
}

#[test]
fn an_unknown_predicate_is_invalid_input_not_a_verdict() {
    let world = fixture("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let root = world.path();
    let claims = root.join("bad.claims");
    std::fs::write(
        &claims,
        "symbol:src/lib.rs::alpha DEFENESTRATES symbol:src/lib.rs::beta\n",
    )
    .unwrap();

    let (stdout, stderr, code) = run(root, &["report", claims.to_str().unwrap()]);
    assert_eq!(code, 3, "stdout={stdout} stderr={stderr}");
    assert!(stderr.contains("unknown predicate"), "{stderr}");
    assert!(
        !root.join("bad.report.md").exists(),
        "a refused claims file must not leave a half-written report"
    );
}
