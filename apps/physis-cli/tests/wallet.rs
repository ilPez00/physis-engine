//! Claims wallet acceptance: seal records the gate's verdicts and receipts;
//! verify re-gates them and reports verdict drift instead of trusting the
//! artifact. Exit codes mirror `gate` (0/1/2), malformed input is 3.

use std::path::Path;
use std::process::Command;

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

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

fn run(root: &Path, args: &[&str]) -> (String, String, i32) {
    let mut cmd = physis();
    cmd.args(args);
    // `wallet diff` takes no `--path` (two artifacts, no world); every other
    // verb here does.
    let artifact_only = args.first() == Some(&"wallet") && args.get(1) == Some(&"diff");
    if !artifact_only {
        cmd.arg("--path").arg(root);
    }
    let out = cmd.output().expect("physis wallet");
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        out.status.code().unwrap_or(-1),
    )
}

const CLAIM: &str = "symbol:src/lib.rs::alpha CALLS symbol:src/lib.rs::beta";

#[test]
fn sealed_wallet_roundtrips_and_is_byte_stable() {
    let world = fixture("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let root = world.path();
    let claims = root.join("demo.claims");
    write(&claims, CLAIM);

    let (stdout, stderr, code) = run(
        root,
        &[
            "wallet",
            "seal",
            claims.to_str().unwrap(),
            "--out",
            root.join("a.wallet.json").to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    assert!(
        stdout.contains("WALLET sealed 1 claim(s): 1 verified, 0 refuted, 0 no evidence"),
        "{stdout}"
    );

    let wallet: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("a.wallet.json")).unwrap())
            .unwrap();
    assert_eq!(wallet["wallet"], 1);
    assert_eq!(wallet["claims"][0]["state"], "verified");
    assert!(
        wallet["claims"][0]["rows"][0]
            .as_str()
            .unwrap()
            .contains("(#"),
        "the wallet must keep the receipt seq: {wallet}"
    );
    assert_eq!(wallet["summary"]["exit"], 0);

    // A second seal of the same world is byte-identical (no clock in the
    // artifact) — two wallets of the same world cannot disagree.
    let (_, _, code) = run(
        root,
        &[
            "wallet",
            "seal",
            claims.to_str().unwrap(),
            "--out",
            root.join("b.wallet.json").to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0);
    assert_eq!(
        std::fs::read(root.join("a.wallet.json")).unwrap(),
        std::fs::read(root.join("b.wallet.json")).unwrap()
    );

    // Verify: no drift, exit 0, and the default output path is predictable.
    let (stdout, stderr, code) = run(
        root,
        &[
            "wallet",
            "verify",
            root.join("a.wallet.json").to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("= verified (sealed verified)"), "{stdout}");
    assert!(
        stdout.contains("1 verified, 0 refuted, 0 no evidence · drifted 0 · receipts moved 0"),
        "{stdout}"
    );

    let (_, _, code) = run(root, &["wallet", "seal", claims.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert!(
        root.join("demo.wallet.json").is_file(),
        "seal must default beside the claims file"
    );
}

#[test]
fn verify_reports_drift_when_the_world_loses_the_edge() {
    let world = fixture("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let root = world.path();
    let claims = root.join("demo.claims");
    write(&claims, CLAIM);
    let wallet = root.join("demo.wallet.json");
    let (_, _, code) = run(
        root,
        &[
            "wallet",
            "seal",
            claims.to_str().unwrap(),
            "--out",
            wallet.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0);

    // The world moves: the observed edge disappears.
    std::fs::write(
        root.join("src/lib.rs"),
        "pub fn alpha() {}\npub fn beta() {}\n",
    )
    .unwrap();
    let out = physis()
        .arg("observe")
        .arg(root)
        .output()
        .expect("re-observe");
    assert!(out.status.success(), "{out:?}");

    let (stdout, stderr, code) = run(root, &["wallet", "verify", wallet.to_str().unwrap()]);
    assert_eq!(
        code, 2,
        "a lost edge is no_evidence, not refuted: {stdout} {stderr}"
    );
    assert!(
        stdout.contains("! no_evidence (sealed verified)"),
        "{stdout}"
    );
    assert!(stdout.contains("drifted 1 · receipts moved 1"), "{stdout}");

    let (stdout, _, code) = run(
        root,
        &["wallet", "verify", wallet.to_str().unwrap(), "--json"],
    );
    assert_eq!(code, 2);
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["summary"]["drifted"], 1);
    assert_eq!(report["claims"][0]["drift"], true);
    assert_eq!(report["claims"][0]["current_state"], "no_evidence");
}

#[test]
fn malformed_input_is_refused_with_exit_3() {
    let world = fixture("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let root = world.path();

    let broken = root.join("broken.claims");
    write(&broken, "not-enough-fields\n");
    let (_, stderr, code) = run(
        root,
        &[
            "wallet",
            "seal",
            broken.to_str().unwrap(),
            "--out",
            root.join("x.wallet.json").to_str().unwrap(),
        ],
    );
    assert_eq!(code, 3, "{stderr}");
    assert!(stderr.contains("INVALID"), "{stderr}");
    assert!(
        stderr.contains("expected `source PREDICATE target`"),
        "{stderr}"
    );

    let foreign = root.join("foreign.wallet.json");
    write(&foreign, "{\"hello\": 1}\n");
    let (_, stderr, code) = run(root, &["wallet", "verify", foreign.to_str().unwrap()]);
    assert_eq!(code, 3, "{stderr}");
    assert!(stderr.contains("INVALID"), "{stderr}");
    assert!(stderr.contains("wallet format"), "{stderr}");
}

#[test]
fn wallet_draft_from_a_remembered_note_never_invents_a_claim() {
    let world = fixture("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let root = world.path();
    let remember = physis()
        .arg("remember")
        .arg("fixed src/gone.rs and cite src/lib.rs in the audit")
        .arg("--actor")
        .arg("bench")
        .arg("--outcome")
        .arg("success")
        .arg("--path")
        .arg(root)
        .output()
        .expect("physis remember");
    assert!(remember.status.success(), "{remember:?}");

    // The note's seq is printed by `physis memory --json`; the draft is
    // written from that same record.
    let mem = physis()
        .arg("memory")
        .arg("--path")
        .arg(root)
        .arg("--json")
        .output()
        .expect("physis memory");
    let seq: u64 = serde_json::from_slice::<serde_json::Value>(&mem.stdout).unwrap()["notes"][0]
        ["seq"]
        .as_u64()
        .unwrap();

    let draft = root.join("draft.wallet.claims");
    let (out, _, code) = run(
        root,
        &[
            "wallet",
            "draft",
            &seq.to_string(),
            "--out",
            draft.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{out}");
    let text = std::fs::read_to_string(&draft).unwrap();
    assert!(text.contains("# claims draft from note #"), "{text}");
    assert!(
        text.contains("note text (verbatim): fixed src/gone.rs"),
        "{text}"
    );
    assert!(
        text.contains("#   file:src/gone.rs"),
        "the cited path must be named: {text}"
    );
    // Every content line is a comment: no claim triple is invented.
    for line in text.lines() {
        assert!(
            line.is_empty() || line.starts_with('#'),
            "the draft must not invent a claim: {line}"
        );
    }

    // A wrong seq is refused, never defaulted.
    let (_, stderr, code) = run(
        root,
        &[
            "wallet",
            "draft",
            "999999",
            "--out",
            root.join("nope.claims").to_str().unwrap(),
        ],
    );
    assert_eq!(code, 3, "{stderr}");
    assert!(stderr.contains("no `note:` observation"), "{stderr}");
}

#[test]
fn seal_observe_works_on_a_cold_tree_and_records_the_world() {
    // No prior `physis observe`: --observe is the one-call CI path.
    let dir = tempfile::tempdir().expect("fixture dir");
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn alpha() { beta(); }\npub fn beta() {}\n",
    )
    .unwrap();
    let claims = dir.path().join("ci.claims");
    write(&claims, CLAIM);
    let wallet = dir.path().join("ci.wallet.json");
    let (stdout, stderr, code) = run(
        dir.path(),
        &[
            "wallet",
            "seal",
            claims.to_str().unwrap(),
            "--out",
            wallet.to_str().unwrap(),
            "--observe",
        ],
    );
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("1 verified"), "{stdout}");
    let artifact: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&wallet).unwrap()).unwrap();
    assert_eq!(artifact["claims"][0]["state"], "verified");
    assert!(
        artifact["world"].get("revision").is_some(),
        "the wallet must name the world it was sealed against: {artifact}"
    );
}

#[test]
fn wallet_diff_reports_regressions_moves_and_additions() {
    let world = fixture("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let root = world.path();
    let claims = root.join("demo.claims");
    write(&claims, CLAIM);
    let old = root.join("old.wallet.json");
    let (_, _, code) = run(
        root,
        &[
            "wallet",
            "seal",
            claims.to_str().unwrap(),
            "--out",
            old.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0);

    // Same wallet: nothing moved, exit 0.
    let (stdout, _, code) = run(
        root,
        &[
            "wallet",
            "diff",
            old.to_str().unwrap(),
            old.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{stdout}");
    assert!(stdout.contains("= verified"), "{stdout}");
    assert!(stdout.contains("+0 -0 ~0 · receipts moved 0"), "{stdout}");

    // The world loses the edge, a second seal records the regression.
    std::fs::write(
        root.join("src/lib.rs"),
        "pub fn alpha() {}\npub fn beta() {}\n",
    )
    .unwrap();
    let observe = physis()
        .arg("observe")
        .arg(root)
        .output()
        .expect("re-observe");
    assert!(observe.status.success(), "{observe:?}");
    let new = root.join("new.wallet.json");
    let (_, _, code) = run(
        root,
        &[
            "wallet",
            "seal",
            claims.to_str().unwrap(),
            "--out",
            new.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 2);

    let (stdout, _, code) = run(
        root,
        &[
            "wallet",
            "diff",
            old.to_str().unwrap(),
            new.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 2, "the new wallet's gate exit must survive: {stdout}");
    assert!(
        stdout.contains("~ verified -> no_evidence"),
        "the regression must be named, not inferred: {stdout}"
    );
    assert!(stdout.contains("+0 -0 ~1"), "{stdout}");

    // A claim present only in the newer wallet is `+`, only in the old `-`.
    let extended = root.join("extended.claims");
    write(
        &extended,
        &format!("{CLAIM}\nsymbol:ghosts::x CALLS symbol:src/lib.rs::beta\n"),
    );
    let wider = root.join("wider.wallet.json");
    run(
        root,
        &[
            "wallet",
            "seal",
            extended.to_str().unwrap(),
            "--out",
            wider.to_str().unwrap(),
        ],
    );
    let (stdout, _, code) = run(
        root,
        &[
            "wallet",
            "diff",
            old.to_str().unwrap(),
            wider.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 2, "{stdout}");
    assert!(stdout.contains("+ no_evidence"), "{stdout}");
    let (stdout, _, _) = run(
        root,
        &[
            "wallet",
            "diff",
            wider.to_str().unwrap(),
            old.to_str().unwrap(),
        ],
    );
    assert!(
        stdout.contains("- no_evidence"),
        "a removed claim must be visible as removal: {stdout}"
    );
}
