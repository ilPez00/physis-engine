//! Opaque handles (mint/resolve/inspect) + absence-lane kill switch.
//!
//! The handle is denotation-free: mint derives it, resolve maps it
//! back (operator-side), inspect shows structure only — no names,
//! no paths. The env switch disables the absence lane for bench
//! protocols that must measure retrieval under renaming.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn run(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> (bool, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_physis"));
    cmd.args(args).current_dir(dir);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out: Output = cmd.output().expect("run physis");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

fn physis(dir: &Path, args: &[&str]) -> (bool, String) {
    run(dir, args, &[])
}

fn fixture() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "physis-opaque-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a.py"), "def helper():\n    return 1\n").unwrap();
    fs::write(
        dir.join("b.py"),
        "from a import helper\n\ndef run():\n    return helper()\n",
    )
    .unwrap();
    let (ok, out) = physis(&dir, &["observe"]);
    assert!(ok, "observe failed: {out}");
    dir
}

fn handle_of(out: &str) -> String {
    out.split(|c: char| c.is_whitespace() || c == '"' || c == '{' || c == '}')
        .find(|t| t.starts_with("Ω-"))
        .expect("handle token in output")
        .trim_end_matches(['.', ',', ')', ':'])
        .to_string()
}

#[test]
fn opaque_mint_resolve_inspect_roundtrip() {
    let dir = fixture();
    let (ok, out) = physis(
        &dir,
        &["opaque", "mint", "symbol:a.py::helper", "--path", "."],
    );
    assert!(ok, "mint failed: {out}");
    let handle = handle_of(&out);
    assert!(handle.len() > 4, "handle looks opaque: {handle}");

    let (ok, out) = physis(&dir, &["opaque", "resolve", &handle, "--path", "."]);
    assert!(ok, "resolve failed: {out}");
    assert!(out.contains("symbol:a.py::helper"), "{out}");

    let (ok, out) = physis(&dir, &["opaque", "inspect", &handle, "--path", "."]);
    assert!(ok, "inspect failed: {out}");
    assert!(out.contains(&handle), "inspect names the handle: {out}");
    assert!(!out.contains("helper"), "inspect leaks denotation: {out}");
    assert!(!out.contains("a.py"), "inspect leaks path: {out}");

    // Unknown entity / handle refuse.
    let (ok, _) = physis(
        &dir,
        &["opaque", "mint", "symbol:nope.py::zz", "--path", "."],
    );
    assert!(!ok, "mint of unknown entity must refuse");
    let (ok, _) = physis(
        &dir,
        &["opaque", "resolve", "Ω-000000deadbeef", "--path", "."],
    );
    assert!(!ok, "resolve of unknown handle must refuse");
}

#[test]
fn absence_lane_switch_disables_abstention() {
    let dir = fixture();
    let q = "Where does the engine elect a leader among replicas, and where is the leadership lease stored?";
    let (ok, out) = physis(&dir, &["search", q, "--path", "."]);
    assert!(ok, "search failed: {out}");
    assert!(out.contains("no match"), "lane on abstains: {out}");

    let (ok, out) = run(
        &dir,
        &["search", q, "--path", "."],
        &[("PHYSIS_ABSENCE_LANE", "off")],
    );
    assert!(ok, "search with lane off failed: {out}");
    assert!(
        !out.contains("no match"),
        "lane off must not take the absence exit: {out}"
    );
}

#[test]
fn opaque_derivation_renames_snapshot_ids() {
    let dir = fixture();

    let (ok, out) = physis(&dir, &["object", "list", "--kind", "symbol", "--json"]);
    assert!(ok, "list failed: {out}");
    assert!(
        out.contains("symbol:a.py::helper"),
        "named ids by default: {out}"
    );

    // Derivation-time renaming: ids become handles, denotations gone.
    let (ok, out) = run(
        &dir,
        &["object", "list", "--kind", "symbol", "--json"],
        &[("PHYSIS_OPAQUE", "1")],
    );
    assert!(ok, "opaque list failed: {out}");
    assert!(out.contains("Ω-"), "handles present: {out}");
    assert!(!out.contains("symbol:a.py"), "denotation leaked: {out}");
    let h1 = handle_of(&out);

    // A different salt derives different handles (derangement channel).
    let (ok, out2) = run(
        &dir,
        &["object", "list", "--kind", "symbol", "--json"],
        &[("PHYSIS_OPAQUE", "derange42")],
    );
    assert!(ok, "salted list failed: {out2}");
    let h2 = handle_of(&out2);
    assert_ne!(h1, h2, "salt must change derived handles");

    // Search under opaque derivation acts on handles, not names.
    let (ok, out) = run(
        &dir,
        &["search", "helper return", "--path", "."],
        &[("PHYSIS_OPAQUE", "1"), ("PHYSIS_ABSENCE_LANE", "off")],
    );
    assert!(ok, "opaque search failed: {out}");
    assert!(!out.contains("symbol:a.py"), "search leaked id: {out}");
    assert!(
        out.contains("Ω-"),
        "opaque search must still retrieve: {out}"
    );

    // Paths-only rendering resolves handles back to owning files.
    let (ok, out) = run(
        &dir,
        &["compile", "helper", "--render", "paths", "--path", "."],
        &[("PHYSIS_OPAQUE", "1"), ("PHYSIS_ABSENCE_LANE", "off")],
    );
    assert!(ok, "opaque compile failed: {out}");
    assert!(out.contains("a.py"), "paths render resolves handle: {out}");
}

/// Emergent property (found live 2026-12-08, §41): a sealed wallet
/// verifies identically across named/renamed modes — proofs
/// survive renaming of the world they prove things about.
#[test]
fn wallet_verdicts_portable_across_renaming() {
    let dir = fixture();
    fs::write(
        dir.join("claims.txt"),
        "symbol:b.py::run CALLS symbol:a.py::helper\n",
    )
    .unwrap();
    let named_wallet = dir.join("w-named.json");
    let (ok, out) = physis(
        &dir,
        &[
            "wallet",
            "seal",
            "claims.txt",
            "--out",
            named_wallet.to_str().unwrap(),
        ],
    );
    assert!(ok, "named seal failed: {out}");
    assert!(out.contains("1 verified"), "named seal: {out}");

    // Verify the named-sealed wallet under renaming: same verdict.
    let (ok, out) = run(
        &dir,
        &["wallet", "verify", named_wallet.to_str().unwrap()],
        &[("PHYSIS_OPAQUE", "1")],
    );
    assert!(ok, "opaque verify of named wallet failed: {out}");
    assert!(out.contains("drifted 0"), "verdicts must not move: {out}");
    assert!(out.contains("1 verified"), "verdict preserved: {out}");

    // And the reverse direction.
    let opaque_wallet = dir.join("w-opaque.json");
    let (ok, out) = run(
        &dir,
        &[
            "wallet",
            "seal",
            "claims.txt",
            "--out",
            opaque_wallet.to_str().unwrap(),
        ],
        &[("PHYSIS_OPAQUE", "1")],
    );
    assert!(ok, "opaque seal failed: {out}");
    let (ok, out) = physis(&dir, &["wallet", "verify", opaque_wallet.to_str().unwrap()]);
    assert!(ok, "named verify of opaque wallet failed: {out}");
    assert!(out.contains("drifted 0"), "verdicts must not move: {out}");
}
