//! P5 acceptance: the memory pane shows the CLI's own rows (#seq, the
//! embedder that actually ranked, stale citations), and the claims pane is the
//! same three-state gate — verified | refuted | no_evidence — with its exit
//! code preserved.

use std::path::Path;
use std::process::Command;

fn physis_bin() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("PHYSIS_BIN") {
        return p.into();
    }
    let here = std::env::current_exe().expect("test binary path");
    let candidate = here
        .parent()
        .and_then(|deps| deps.parent())
        .expect("target/debug")
        .join("physis");
    assert!(
        candidate.is_file(),
        "physis binary not found at {}; build it with `cargo build -p physis-cli` \
         or set PHYSIS_BIN",
        candidate.display()
    );
    candidate
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("fixture dir");
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn alpha() { beta(); }\npub fn beta() {}\n",
    )
    .unwrap();
    let out = Command::new(physis_bin())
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

fn run(root: &Path, extra: &[&str], embedder: &str) -> (String, i32) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_physis-overlay"));
    cmd.arg("--snapshot")
        .arg("--path")
        .arg(root)
        .arg("--physis")
        .arg(physis_bin());
    cmd.env("PHYSIS_EMBEDDER", embedder);
    for arg in extra {
        cmd.arg(arg);
    }
    let out = cmd.output().expect("overlay should run");
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        out.status.code().unwrap_or(-1),
    )
}

#[test]
fn memory_pane_reports_rows_seq_embedder_and_stale_citations() {
    let world = fixture();
    let root = world.path();
    let remember = Command::new(physis_bin())
        .arg("remember")
        .arg("fixed src/gone.rs during the overlay work")
        .arg("--actor")
        .arg("opencode")
        .arg("--outcome")
        .arg("success")
        .arg("--path")
        .arg(root)
        .output()
        .expect("physis remember");
    assert!(remember.status.success(), "{remember:?}");

    let (text, code) = run(root, &["--memory", "overlay"], "rp");
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("MEMORY · embedder random-projection · semantic:false"),
        "{text}"
    );
    // The CLI's own row: seq, outcome, actor, and the stale citation it found.
    assert!(text.contains("#"), "{text}");
    assert!(text.contains("success opencode"), "{text}");
    assert!(
        text.contains("fixed src/gone.rs during the overlay work"),
        "{text}"
    );
    assert!(text.contains("stale: src/gone.rs"), "{text}");
}

#[test]
fn claims_pane_keeps_the_three_states_and_the_gate_exit() {
    let world = fixture();
    let root = world.path();
    let claims = root.join("demo.claims");
    std::fs::write(
        &claims,
        "symbol:src/lib.rs::alpha CALLS symbol:src/lib.rs::beta\n\
         symbol:ghost::nope CALLS symbol:src/lib.rs::beta\n",
    )
    .unwrap();

    let (text, code) = run(root, &["--claims", claims.to_str().unwrap()], "rp");
    assert_eq!(code, 2, "the gate's no-evidence exit must survive: {text}");
    assert!(
        text.contains("CLAIMS · 2 claim(s): 1 verified, 0 refuted, 1 no evidence · exit 2"),
        "{text}"
    );
    assert!(
        text.contains("no_evidence  symbol:ghost::nope CALLS"),
        "{text}"
    );
    assert!(
        text.contains("unknown endpoint `symbol:ghost::nope`"),
        "{text}"
    );
    // The verified row carries its receipt seq, verbatim from the gate.
    assert!(
        text.contains("symbol:src/lib.rs::alpha --CALLS--> symbol:src/lib.rs::beta (#"),
        "{text}"
    );

    let (again, code) = run(root, &["--claims", claims.to_str().unwrap()], "rp");
    assert_eq!(code, 2);
    assert_eq!(text, again, "the pane must be deterministic");
}

#[test]
fn empty_memory_says_so_instead_of_showing_nothing() {
    let world = fixture();
    let (text, code) = run(world.path(), &["--memory", "overlay"], "rp");
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("MEMORY ·"), "{text}");
    assert!(
        text.contains("no remembered outcomes match"),
        "an empty recall must say it is empty: {text}"
    );
}
