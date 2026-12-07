//! The voice transcript and typed request enter the same offline interpreter.
use std::process::Command;

fn call(dir: &std::path::Path, words: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_physis"))
        .arg("jarvis")
        .arg("--path")
        .arg(dir)
        .args(words)
        .output()
        .expect("run physis");
    assert!(
        out.status.success(),
        "stderr {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn typed_assertion_and_spoken_equivalent_share_world_evidence() {
    let d = tempfile::tempdir().unwrap();
    let report = call(d.path(), &["Remember that camera is part of device"]);
    assert!(report.contains("not independently verified"), "{report}");
    call(d.path(), &["assert device | is_a | equipment"]);
    let report = call(d.path(), &["Is it true that camera is part of device"]);
    assert!(report.contains("Supported"), "{report}");
    let report = call(d.path(), &["verify camera | part_of | equipment"]);
    assert!(report.contains("Unknown"), "{report}"); // part_of then is_a does not imply part_of
    let report = call(d.path(), &["world"]);
    assert!(
        report.contains("claim") || report.contains("entities"),
        "{report}"
    );
}

#[test]
fn relationship_text_does_not_turn_a_negative_claim_positive() {
    let d = tempfile::tempdir().unwrap();
    call(d.path(), &["assert not camera | located_at | lab"]);
    for query in ["where camera", "relations camera"] {
        let text = call(d.path(), &[query]);
        assert!(text.contains("NOT camera LocatedAt lab"), "{query}: {text}");
    }
}
#[test]
fn sorting_requires_explicit_apply_and_uses_preview() {
    let d = tempfile::tempdir().unwrap();
    let inbox = d.path().join("Inbox");
    std::fs::create_dir(&inbox).unwrap();
    std::fs::write(inbox.join("memo.pdf"), "test").unwrap();
    let preview = call(d.path(), &["Organize folder Inbox"]);
    assert!(preview.contains("PREVIEW"), "{preview}");
    assert!(inbox.join("memo.pdf").exists());
    let applied = call(d.path(), &["--apply", "sort Inbox"]);
    assert!(applied.contains("APPLIED 1"), "{applied}");
    assert!(inbox.join("Sorted/Documents/memo.pdf").exists());
}
#[test]
fn context_has_a_hard_budget_and_does_not_invent_semantics() {
    let d = tempfile::tempdir().unwrap();
    // Deterministic fixture: force the lexical embedder regardless of an
    // ambient Ollama, so the fixture never claims or depends on the
    // environment's capability.
    let out = Command::new(env!("CARGO_BIN_EXE_physis"))
        .arg("jarvis")
        .arg("--path")
        .arg(d.path())
        .env("PHYSIS_EMBEDDER", "rp")
        .args(["--budget", "100", "context missing object"])
        .output()
        .expect("run physis");
    assert!(
        out.status.success(),
        "stderr {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = String::from_utf8(out.stdout).unwrap();
    assert!(out.contains("100 heuristic tok"), "{out}");
    assert!(out.contains("semantic=false"), "{out}");
}

#[cfg(unix)]
#[test]
fn listen_can_send_local_transcript_to_opencode() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let model = d.path().join("model.bin");
    std::fs::write(&model, "fixture").unwrap();
    for (name, script) in [
        ("arecord", "#!/bin/sh\nexit 0\n"),
        ("whisper-cli", "#!/bin/sh\nwhile [ $# -gt 0 ]; do if [ \"$1\" = -of ]; then printf 'hello from voice' > \"$2.txt\"; exit; fi; shift; done\nexit 1\n"),
        ("opencode", "#!/bin/sh\ncat > captured.txt\nprintf 'harness received transcript\\n'\n"),
    ] {
        let path = d.path().join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["jarvis", "--listen", "--opencode", "--path"])
        .arg(d.path())
        .arg("--model")
        .arg(&model)
        .env("PATH", format!("{}:/usr/bin:/bin", d.path().display()))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(d.path().join("captured.txt")).unwrap(),
        "hello from voice"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("configured provider"));
}
