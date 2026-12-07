//! P7: the three demo cards are reachable through the overlay's own surfaces,
//! so the GUI demo and the CLI receipt are the same engine, not two stories.
//!
//! Card 1 — the claim gate abstains (claims pane).
//! Card 2 — memory ranking reports the embedder that actually ran (memory pane).
//! Card 3 — two roots, one union, zero cross-root rows (federate pane).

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

fn world(src: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("fixture dir");
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), src).unwrap();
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

fn run(root: &Path, extra: &[&str]) -> (String, i32) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_physis-overlay"));
    cmd.arg("--snapshot")
        .arg("--path")
        .arg(root)
        .arg("--physis")
        .arg(physis_bin());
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
fn card1_claim_gate_abstains_inside_the_overlay() {
    let world = world("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let root = world.path();
    let claims = root.join("card1.claims");
    std::fs::write(
        &claims,
        "symbol:src/lib.rs::alpha CALLS symbol:src/lib.rs::beta\n\
         symbol:src/lib.rs::beta CALLS symbol:src/lib.rs::alpha\n\
         symbol:ghost::nope CALLS symbol:src/lib.rs::beta\n",
    )
    .unwrap();

    let (text, code) = run(root, &["--claims", claims.to_str().unwrap()]);
    assert_eq!(code, 2, "{text}");
    assert!(
        text.contains("CLAIMS · 3 claim(s): 1 verified, 0 refuted, 2 no evidence"),
        "{text}"
    );
    assert!(
        text.contains("symbol:src/lib.rs::alpha --CALLS--> symbol:src/lib.rs::beta (#"),
        "the verified claim must carry its observation seq: {text}"
    );
    assert!(
        text.contains(
            "no cited CALLS edge from the first to the second; absence is not refutation"
        ),
        "absence must not be refutation: {text}"
    );
}

#[test]
fn card2_memory_pane_labels_the_leg_that_ranked() {
    let world = world("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let root = world.path();
    let remember = Command::new(physis_bin())
        .arg("remember")
        .arg("encoder bench: semantic ranking proven against paraphrases")
        .arg("--actor")
        .arg("opencode")
        .arg("--outcome")
        .arg("success")
        .arg("--path")
        .arg(root)
        .output()
        .expect("physis remember");
    assert!(remember.status.success());

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_physis-overlay"));
    cmd.arg("--snapshot")
        .arg("--path")
        .arg(root)
        .arg("--physis")
        .arg(physis_bin())
        .arg("--memory")
        .arg("encoder");
    // No override: the pane must report whatever the machine actually selected.
    cmd.env_remove("PHYSIS_EMBEDDER");
    let out = cmd.output().expect("overlay memory pane");
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{text}");
    let header = text
        .lines()
        .find(|l| l.starts_with("MEMORY · "))
        .expect("memory header");
    let embedder = header
        .split("embedder ")
        .nth(1)
        .and_then(|s| s.split(" · ").next())
        .expect("embedder label");
    let semantic = header
        .split("semantic:")
        .nth(1)
        .and_then(|s| s.split(' ').next())
        .expect("semantic field");
    match embedder {
        "random-projection" => assert_eq!(
            semantic, "false",
            "a lexical hasher cannot call itself semantic"
        ),
        "ollama" | "openai-compatible" | "embed:bge-small" => {
            assert_eq!(semantic, "true", "{header}")
        }
        other => panic!("unexpected embedder label `{other}`"),
    }
    assert!(
        text.contains("encoder bench: semantic ranking proven against paraphrases"),
        "{text}"
    );
    assert!(text.contains("#"), "rows carry their seq: {text}");
}

#[test]
fn card3_federate_pane_shows_zero_cross_root_rows() {
    let a = world("pub fn alpha() { beta(); }\npub fn beta() {}\n");
    let b = world("pub fn delta() {}\n");
    let store = tempfile::tempdir().expect("federate store");

    let (text, code) = run(
        a.path(),
        &[
            "--federate",
            "symbol:r0:src/lib.rs::alpha",
            "--root",
            b.path().to_str().unwrap(),
            "--federate-store",
            store.path().to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("FEDERATE symbol:r0:src/lib.rs::alpha --CALLS-- across 2 root(s)"),
        "{text}"
    );
    assert!(text.contains("  r0 "), "{text}");
    assert!(text.contains("  r1 "), "{text}");
    let edges = text
        .lines()
        .find_map(|l| l.strip_prefix("EDGES "))
        .and_then(|n| n.parse::<usize>().ok())
        .expect("edge count");
    assert!(edges >= 1, "the root-0 answer must be found: {text}");
    assert!(text.contains("cross_root_rows=0"), "{text}");
    assert!(
        text.contains("symbol:r0:src/lib.rs::alpha --CALLS--> symbol:r0:src/lib.rs::beta"),
        "{text}"
    );
}
