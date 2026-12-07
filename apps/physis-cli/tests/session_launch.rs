//! SESSION-01 contract: a Physis session binds to a native harness session,
//! continues that same native session, and records tool calls as they stream.
//
//! The harness is a stub placed on `PATH`, so this proves the CLI protocol
//! and event-log binding without spending a model turn or needing network.
//! A real OpenCode GUI-close/reopen acceptance is still a separate live test.

use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_physis")
}

fn run(args: &[&str], path_env: &str) -> Output {
    Command::new(bin())
        .args(args)
        .env("PATH", path_env)
        .output()
        .expect("the built physis binary must be spawnable")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A stub OpenCode that announces a native session and emits one tool call
/// only when it is invoked with that native session's `-s` resume argument.
fn stub_opencode(dir: &Path) -> PathBuf {
    let path = dir.join("opencode");
    let script = format!(
        "#!/bin/sh\nDIR='{}'\nprintf 'args=%s\\nsession=%s\\n' \"$*\" \"$PHYSIS_SESSION_ID\" >> \"$DIR/calls.log\"\nprintf '%s\\n' '{{\"type\":\"step_start\",\"sessionID\":\"ses_fake123\"}}'\ncase \" $* \" in\n  *\" -s ses_fake123 \"*)\n    printf '%s\\n' '{{\"type\":\"tool_use\",\"sessionID\":\"ses_fake123\",\"part\":{{\"type\":\"tool\",\"tool\":\"bash\",\"callID\":\"call-continued\",\"state\":{{\"status\":\"completed\",\"title\":\"echo continued\"}}}}}}'\n    ;;\nesac\nexit 0\n",
        dir.display()
    );
    std::fs::write(&path, script).unwrap();
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).unwrap();
    path
}

#[test]
fn launch_continue_and_attach_preserve_the_native_session() {
    let tree = tempfile::tempdir().unwrap();
    std::fs::write(tree.path().join("lib.rs"), "pub fn alpha() -> u32 { 41 }\n").unwrap();
    let in_tree = tree.path().to_str().unwrap().to_string();

    let observed = run(
        &["observe", "--json", &in_tree],
        &std::env::var("PATH").unwrap(),
    );
    assert!(observed.status.success(), "observe: {}", stderr(&observed));

    let stubs = tempfile::tempdir().unwrap();
    stub_opencode(stubs.path());
    let path_env = format!(
        "{}:{}",
        stubs.path().display(),
        std::env::var("PATH").unwrap()
    );

    let launched = run(
        &[
            "session",
            "launch",
            "--adapter",
            "opencode",
            "--task",
            "prove binding",
            "--id",
            "S1",
            "--path",
            &in_tree,
        ],
        &path_env,
    );
    let out = String::from_utf8_lossy(&launched.stdout).into_owned();
    assert!(
        launched.status.success(),
        "launch failed: {}",
        stderr(&launched)
    );
    assert!(
        out.contains("ses_fake123"),
        "the native id must be reported:\n{out}"
    );
    assert!(
        out.contains("session S1"),
        "the bound session must be named:\n{out}"
    );

    let attached = run(&["session", "attach", "S1", "--path", &in_tree], &path_env);
    assert!(attached.status.success(), "attach: {}", stderr(&attached));
    let hint = String::from_utf8_lossy(&attached.stdout).into_owned();
    assert!(
        hint.contains("continue: physis session continue S1"),
        "{hint}"
    );
    assert!(hint.contains("native fallback"), "{hint}");
    assert!(hint.contains("ses_fake123"), "{hint}");
    assert!(
        hint.contains("not running"),
        "the stub already exited: {hint}"
    );

    let continued = run(
        &[
            "session",
            "continue",
            "S1",
            "--task",
            "continue proof",
            "--path",
            &in_tree,
        ],
        &path_env,
    );
    let continued_out = String::from_utf8_lossy(&continued.stdout).into_owned();
    assert!(
        continued.status.success(),
        "continue failed: {}\n{continued_out}",
        stderr(&continued)
    );
    assert!(continued_out.contains("continued"), "{continued_out}");
    assert!(
        continued_out.contains("1 tool call(s) recorded as they streamed"),
        "{continued_out}"
    );

    let calls = std::fs::read_to_string(stubs.path().join("calls.log")).unwrap();
    assert!(
        calls.contains("-s ses_fake123"),
        "the native session id was not passed to OpenCode:\n{calls}"
    );
    assert!(
        calls.contains("session=S1"),
        "PHYSIS_SESSION_ID was not preserved:\n{calls}"
    );

    let shown = run(
        &["session", "show", "S1", "--json", "--path", &in_tree],
        &path_env,
    );
    assert!(shown.status.success(), "show: {}", stderr(&shown));
    let record: Value = serde_json::from_slice(&shown.stdout).unwrap();
    let workers = record["workers"].as_array().expect("workers array");
    assert!(
        workers.len() >= 3,
        "launch process, native binding and resumed process must be recorded: {workers:?}"
    );
    let latest_worker = workers.last().unwrap();
    assert_eq!(latest_worker["adapter"], "opencode");
    assert_eq!(latest_worker["native_session"], "ses_fake123");
    assert_eq!(latest_worker["worktree"], in_tree);
    assert!(
        latest_worker["pid"].as_u64().unwrap() > 0,
        "pid must be recorded: {latest_worker}"
    );
    assert!(
        !latest_worker["host"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "host must be recorded"
    );

    let actions = record["actions"].as_array().expect("actions array");
    assert!(
        actions
            .iter()
            .any(|a| a["tool"] == "session.continue" && a["summary"] == "continue proof"),
        "the continuation prompt must be in Physis history: {actions:?}"
    );
    assert!(
        actions
            .iter()
            .any(|a| a["call_id"] == "call-continued" && a["tool"] == "bash"),
        "the resumed tool call must be in the event log: {actions:?}"
    );
    assert!(
        record["checkpoints"].as_array().unwrap().len() >= 3,
        "launch checkpoint plus pre/post continuation checkpoints must be recorded"
    );
}

#[test]
fn continue_refuses_a_moved_world_without_explicit_opt_in() {
    let tree = tempfile::tempdir().unwrap();
    std::fs::write(tree.path().join("lib.rs"), "pub fn alpha() -> u32 { 41 }\n").unwrap();
    let in_tree = tree.path().to_str().unwrap().to_string();
    let observed = run(
        &["observe", "--json", &in_tree],
        &std::env::var("PATH").unwrap(),
    );
    assert!(observed.status.success(), "observe: {}", stderr(&observed));

    let stubs = tempfile::tempdir().unwrap();
    stub_opencode(stubs.path());
    let path_env = format!(
        "{}:{}",
        stubs.path().display(),
        std::env::var("PATH").unwrap()
    );
    let launched = run(
        &[
            "session",
            "launch",
            "--adapter",
            "opencode",
            "--task",
            "prove binding",
            "--id",
            "MOVED",
            "--path",
            &in_tree,
        ],
        &path_env,
    );
    assert!(launched.status.success(), "launch: {}", stderr(&launched));

    std::fs::write(tree.path().join("lib.rs"), "pub fn alpha() -> u32 { 42 }\n").unwrap();
    let observed = run(&["observe", "--json", &in_tree], &path_env);
    assert!(
        observed.status.success(),
        "re-observe: {}",
        stderr(&observed)
    );

    let refused = run(
        &[
            "session",
            "continue",
            "MOVED",
            "--task",
            "do not run",
            "--path",
            &in_tree,
        ],
        &path_env,
    );
    assert!(
        !refused.status.success(),
        "a moved world must not be resumed silently"
    );
    assert!(
        stderr(&refused).contains("worktree revision moved"),
        "unexpected refusal: {}",
        stderr(&refused)
    );

    let allowed = run(
        &[
            "session",
            "continue",
            "MOVED",
            "--task",
            "continue after review",
            "--allow-moved",
            "--path",
            &in_tree,
        ],
        &path_env,
    );
    assert!(
        allowed.status.success(),
        "--allow-moved should permit a reviewed continuation: {}",
        stderr(&allowed)
    );
}

#[test]
fn launch_refuses_an_adapter_without_a_demonstrated_resume() {
    let tree = tempfile::tempdir().unwrap();
    std::fs::write(tree.path().join("lib.rs"), "pub fn alpha() -> u32 { 41 }\n").unwrap();
    let in_tree = tree.path().to_str().unwrap().to_string();
    run(
        &["observe", "--json", &in_tree],
        &std::env::var("PATH").unwrap(),
    );

    let launched = run(
        &[
            "session",
            "launch",
            "--adapter",
            "hermes",
            "--task",
            "x",
            "--path",
            &in_tree,
        ],
        &std::env::var("PATH").unwrap(),
    );
    assert!(!launched.status.success(), "hermes must be refused for now");
    assert!(
        stderr(&launched).contains("demonstrated create"),
        "{}",
        stderr(&launched)
    );
}
