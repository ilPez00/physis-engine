//! Cognitive-package import/export (cogpkg core slice 1).
//!
//! Drives the real binary: import a manifest (assumption set +
//! kind/scope/usage declarations), export it back, re-import
//! refusal, atomic refusal on a bad member seq, dry-run purity.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn physis(dir: &Path, args: &[&str]) -> (bool, String) {
    let out: Output = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run physis");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

fn fixture() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "physis-pkg-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/a.py"), "def helper():\n    return 1\n").unwrap();
    fs::write(
        dir.join("src/b.py"),
        "from a import helper\n\ndef run():\n    return helper()\n",
    )
    .unwrap();
    let (ok, out) = physis(&dir, &["observe"]);
    assert!(ok, "observe failed: {out}");
    dir
}

fn admitted_seq(dir: &Path) -> String {
    let (ok, out) = physis(
        dir,
        &[
            "declare",
            "printer:setup",
            "RUNS",
            "job:bootstrap",
            "--path",
            ".",
        ],
    );
    assert!(ok, "declare failed: {out}");
    let seq = out
        .split("seq ")
        .nth(1)
        .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
        .expect("seq in declare output");
    seq.to_string()
}

fn manifest(dir: &Path, seq: &str, members_override: Option<&str>) -> PathBuf {
    let members = members_override.unwrap_or(seq);
    let text = format!(
        r##"{{
  "format": "physis-cognitive-package",
  "version": 1,
  "name": "paper-triage",
  "package_version": "1.2.0",
  "description": "test package",
  "assumption_sets": [
    {{"name": "trusted", "members": ["{members}"]}}
  ],
  "declarations": [
    {{"source": "printer:invoice-run", "predicate": "RUNS", "target": "job:monthly",
      "kind": "attention", "scope": "demo", "usage": {{"factual_inference": false}}}},
    {{"source": "printer:nightly", "predicate": "RUNS", "target": "job:daily",
      "kind": "preference", "scope": "demo"}}
  ]
}}"##
    );
    let file = dir.join("pkg.json");
    fs::write(&file, text).unwrap();
    file
}

#[test]
fn package_import_export_roundtrip_and_guards() {
    let dir = fixture();
    let seq = admitted_seq(&dir);
    let file = manifest(&dir, &seq, None);

    // dry run: validates, writes nothing.
    let (ok, out) = physis(
        &dir,
        &[
            "package",
            "import",
            file.to_str().unwrap(),
            "--dry-run",
            "--path",
            ".",
        ],
    );
    assert!(ok, "dry-run import failed: {out}");
    assert!(out.contains("DRY-RUN"), "dry-run named: {out}");
    let (ok, _) = physis(
        &dir,
        &[
            "package",
            "export",
            "paper-triage",
            "--out",
            "exp.json",
            "--path",
            ".",
        ],
    );
    assert!(!ok, "dry-run must not have imported anything");

    // real import.
    let (ok, out) = physis(
        &dir,
        &["package", "import", file.to_str().unwrap(), "--path", "."],
    );
    assert!(ok, "import failed: {out}");
    assert!(out.contains("IMPORTED paper-triage@1.2.0"), "{out}");

    // re-import same version: recorded refusal, exit non-zero.
    let (ok, out) = physis(
        &dir,
        &["package", "import", file.to_str().unwrap(), "--path", "."],
    );
    assert!(!ok, "re-import same version must refuse: {out}");
    assert!(out.contains("already imported"), "{out}");

    // export roundtrip.
    let (ok, out) = physis(
        &dir,
        &[
            "package",
            "export",
            "paper-triage",
            "--out",
            "exp.json",
            "--path",
            ".",
        ],
    );
    assert!(ok, "export failed: {out}");
    let exported = fs::read_to_string(dir.join("exp.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&exported).unwrap();
    assert_eq!(v["name"], "paper-triage");
    assert_eq!(v["package_version"], "1.2.0");
    let sets = v["assumption_sets"].as_array().unwrap();
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0]["name"], "trusted");
    assert_eq!(sets[0]["members"][0], seq);
    let decls = v["declarations"].as_array().unwrap();
    assert_eq!(decls.len(), 2);
    let attn = decls
        .iter()
        .find(|d| d["kind"] == "attention")
        .expect("attention declaration exported");
    assert_eq!(attn["scope"], "demo");
    assert_eq!(attn["usage"]["factual_inference"], false);
    assert_eq!(attn["predicate"], "RUNS");
}

#[test]
fn package_import_bad_member_is_atomic() {
    let dir = fixture();
    let _seq = admitted_seq(&dir);
    let file = manifest(&dir, "1", Some("999999"));
    let (ok, out) = physis(
        &dir,
        &["package", "import", file.to_str().unwrap(), "--path", "."],
    );
    assert!(!ok, "bad member seq must refuse the whole import: {out}");
    assert!(out.contains("REFUSED"), "{out}");
    // Nothing was applied: the package does not exist.
    let (ok, _) = physis(
        &dir,
        &[
            "package",
            "export",
            "paper-triage",
            "--out",
            "exp.json",
            "--path",
            ".",
        ],
    );
    assert!(!ok, "atomic refusal must leave no package behind");
}

#[test]
fn package_export_unknown_name_refuses() {
    let dir = fixture();
    let _seq = admitted_seq(&dir);
    let (ok, out) = physis(
        &dir,
        &[
            "package", "export", "nope", "--out", "exp.json", "--path", ".",
        ],
    );
    assert!(!ok, "unknown package export must refuse: {out}");
}

#[test]
fn package_list_and_show_inspect() {
    let dir = fixture();
    let seq = admitted_seq(&dir);

    // Empty world: list succeeds and shows nothing.
    let (ok, out) = physis(&dir, &["package", "list", "--path", ".", "--json"]);
    assert!(ok, "empty list failed: {out}");
    assert!(!out.contains("paper-triage"), "not imported yet: {out}");

    let file = manifest(&dir, &seq, None);
    let (ok, out) = physis(
        &dir,
        &["package", "import", file.to_str().unwrap(), "--path", "."],
    );
    assert!(ok, "import failed: {out}");

    // List names the package at its latest version with counts.
    let (ok, out) = physis(&dir, &["package", "list", "--path", ".", "--json"]);
    assert!(ok, "list failed: {out}");
    assert!(out.contains("paper-triage"), "{out}");
    assert!(out.contains("1.2.0"), "{out}");

    // Show echoes the manifest (usage flags included).
    let (ok, out) = physis(&dir, &["package", "show", "paper-triage", "--path", "."]);
    assert!(ok, "show failed: {out}");
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["name"], "paper-triage");
    assert_eq!(v["package_version"], "1.2.0");
    assert_eq!(v["declarations"][0]["usage"]["factual_inference"], false);

    // Unknown package refuses.
    let (ok, out) = physis(&dir, &["package", "show", "nope", "--path", "."]);
    assert!(!ok, "unknown show must refuse: {out}");
}

fn caps_manifest(
    dir: &Path,
    file: &str,
    name: &str,
    provides: &[&str],
    requires: &[&str],
) -> PathBuf {
    let arr = |xs: &[&str]| -> String {
        xs.iter()
            .map(|x| format!("\"{x}\""))
            .collect::<Vec<_>>()
            .join(",")
    };
    let text = format!(
        "{{\"format\":\"physis-cognitive-package\",\"version\":1,\"name\":\"{name}\",\"package_version\":\"1.0.0\",\"provides\":[{}],\"requires\":[{}]}}",
        arr(provides),
        arr(requires)
    );
    let path = dir.join(file);
    fs::write(&path, text).unwrap();
    path
}

#[test]
fn package_caps_resolution_refusal_and_listing() {
    let dir = fixture();
    // Provider first.
    let alpha = caps_manifest(&dir, "alpha.json", "alpha", &["swing"], &[]);
    let (ok, out) = physis(
        &dir,
        &["package", "import", alpha.to_str().unwrap(), "--path", "."],
    );
    assert!(ok, "provider import failed: {out}");
    // Consumer resolves against the held provider.
    let beta = caps_manifest(&dir, "beta.json", "beta", &["balance"], &["swing"]);
    let (ok, out) = physis(
        &dir,
        &["package", "import", beta.to_str().unwrap(), "--path", "."],
    );
    assert!(ok, "consumer import failed: {out}");
    // Unsatisfiable requirement refuses atomically.
    let gamma = caps_manifest(&dir, "gamma.json", "gamma", &[], &["missing-cap"]);
    let (ok, out) = physis(
        &dir,
        &["package", "import", gamma.to_str().unwrap(), "--path", "."],
    );
    assert!(!ok, "unresolved import must refuse: {out}");
    assert!(out.contains("missing-cap"), "refusal names the cap: {out}");
    // Caps listing: both providers, nothing unresolved, gamma absent.
    let (ok, out) = physis(&dir, &["package", "caps", "--path", "."]);
    assert!(ok, "caps failed: {out}");
    assert!(
        out.contains("cap swing: provided by alpha@1.0.0"),
        "caps: {out}"
    );
    assert!(
        out.contains("cap balance: provided by beta@1.0.0"),
        "caps: {out}"
    );
    assert!(
        out.contains("2 provided, 0 unresolved"),
        "caps summary: {out}"
    );
    assert!(
        !out.contains("gamma"),
        "refused package held nothing: {out}"
    );
    // Manifest round-trips its caps through show.
    let (ok, out) = physis(&dir, &["package", "show", "beta", "--path", "."]);
    assert!(ok, "show failed: {out}");
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["provides"][0], "balance");
    assert_eq!(v["requires"][0], "swing");
}
