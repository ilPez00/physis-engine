//! P4 acceptance: an actionable line first renders the CLI's own dry run, the
//! apply is the same command run with `--apply` (not a second renderer), and a
//! capability the CLI cannot perform is a refusal — never a fabricated plan.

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
    let inbox = dir.path().join("Inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("photo.jpg"), "jpeg").unwrap();
    std::fs::write(inbox.join("notes.txt"), "text").unwrap();
    std::fs::write(inbox.join("song.mp3"), "audio").unwrap();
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

fn exec(root: &Path, line: &str, apply: bool) -> (String, i32) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_physis-overlay"));
    cmd.arg("--exec")
        .arg(line)
        .arg("--path")
        .arg(root)
        .arg("--physis")
        .arg(physis_bin());
    if apply {
        cmd.arg("--apply");
    }
    let out = cmd.output().expect("overlay should run");
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        out.status.code().unwrap_or(-1),
    )
}

#[test]
fn preview_is_the_cli_dry_run_and_apply_is_the_same_plan() {
    let world = fixture();
    let root = world.path();

    // The CLI's own preview, used as the reference for counts and destinations.
    let reference = Command::new(physis_bin())
        .arg("jarvis")
        .arg("Organize folder Inbox")
        .arg("--path")
        .arg(root)
        .arg("--json")
        .output()
        .expect("reference preview");
    let plan: serde_json::Value = serde_json::from_slice(&reference.stdout).expect("preview json");
    let moves = plan["moves"].as_u64().expect("moves");
    assert_eq!(moves, 3, "{plan}");

    let (preview, code) = exec(root, "Organize folder Inbox", false);
    assert_eq!(code, 0, "{preview}");
    assert!(preview.contains("ROUTE sort-preview"), "{preview}");
    assert!(
        preview.contains(&format!("PREVIEW {moves} move(s)")),
        "{preview}"
    );
    assert!(preview.contains("dry run, nothing moved"), "{preview}");
    for entry in plan["plan"].as_array().expect("plan rows") {
        let to = entry["to"].as_str().expect("destination");
        assert!(
            preview.contains(to),
            "the preview must name the CLI's destination `{to}`:\n{preview}"
        );
    }
    assert!(
        !root.join("Inbox/Sorted").exists(),
        "a preview must not touch the filesystem"
    );

    let (applied, code) = exec(root, "Organize folder Inbox", true);
    assert_eq!(code, 0, "{applied}");
    assert!(applied.contains("ROUTE sort-apply"), "{applied}");
    assert!(
        applied.contains(&format!("APPLIED {moves} move(s)")),
        "{applied}"
    );
    for entry in plan["plan"].as_array().expect("plan rows") {
        let to = entry["to"].as_str().expect("destination");
        assert!(
            std::path::Path::new(to).is_file(),
            "the applied run must land `{to}` on disk"
        );
    }
}

#[test]
fn an_impossible_capability_is_a_refusal_not_a_plan() {
    let world = fixture();
    let (text, code) = exec(world.path(), "Organize folder Nope", false);
    assert_eq!(code, 1, "the CLI's refusal exit code must survive: {text}");
    // Judge the EXEC block only: the snapshot preamble legitimately names the
    // phase lanes (including "PREVIEW -> APPLY") before any command runs.
    let outcome = text
        .rsplit_once("\nEXEC ")
        .map(|(_, block)| block.to_string())
        .expect("exec block");
    assert!(outcome.contains("ROUTE refused"), "{outcome}");
    assert!(outcome.contains("REFUSED"), "{outcome}");
    for invented in ["PREVIEW", "APPLIED", "empty plan"] {
        assert!(
            !outcome.contains(invented),
            "a refusal must not print `{invented}`: {outcome}"
        );
    }
}
