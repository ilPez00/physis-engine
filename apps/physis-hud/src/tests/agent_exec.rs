//! D2 execution-boundary + T3 change-card regressions (HUD side).
//!
//! The preview must arm a packet bound to the world it was compiled
//! against, and the launch must submit exactly those bytes — refusing
//! when the world moved since the preview, or when no preview armed
//! the handoff at all. These failed on the unpatched baseline, where
//! `agent_launch` re-split the raw task string and submitted it with
//! no packet and no root/revision binding.

use crate::app::{agent_launch, agent_preview, packet_digest, previewed_handoff};

/// Small observed tree: fresh store, deterministic revision.
///
/// A plain observe never commits an event, so the revision
/// would stay empty and the preview binding vacuous; the
/// production path that advances the revision is a delegate
/// result against a changed tree, so the fixture ingests one
/// against the fresh tree to bind the preview to a real
/// revision.
fn fixture() -> (tempfile::TempDir, physis_runtime::Runtime) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    std::fs::write(dir.path().join("README.md"), "# fixture\n").unwrap();
    let rt = physis_runtime::Runtime::load(dir.path()).unwrap();
    std::fs::write(dir.path().join("src/seed.rs"), "pub fn seed() {}\n").unwrap();
    let (rt, _) = rt.ingest_delegate_result("jev-review", &[]).unwrap();
    assert!(
        !rt.snap.revision.clone().unwrap_or_default().is_empty(),
        "fixture: a delegate ingest must commit a revision"
    );
    (dir, rt)
}

/// The preview arms the exact packet the launch will submit, bound to
/// the root and revision it was compiled against. The rendered preview
/// text is the CI surface and must not change.
#[test]
fn preview_arms_a_packet_bound_to_root_and_revision() {
    let (dir, rt) = fixture();
    let text = agent_preview(&rt, "jev-review", "explain the budget", 2000);
    assert!(
        text.contains("/agent handoff preview"),
        "preview header must be unchanged, got: {text}"
    );
    assert!(
        text.contains("task: \"explain the budget\""),
        "preview must echo the task, got: {text}"
    );
    let packet = previewed_handoff("jev-review", "explain the budget")
        .expect("preview must arm a bound packet");
    assert_eq!(packet.task, "explain the budget");
    assert_eq!(packet.budget, 2000);
    assert_eq!(packet.root, rt.tree.display().to_string());
    assert_eq!(
        packet.revision,
        rt.snap.revision.clone().unwrap_or_default()
    );
    let _keep = dir;
}

/// A launch after the world moved (a delegate result that
/// changed files commits a delta event and advances the
/// revision — exactly what can happen between the two Enters)
/// must refuse, not submit a packet compiled against a stale
/// world.
#[test]
fn launch_refuses_when_the_world_moved_since_preview() {
    let (dir, rt) = fixture();
    agent_preview(&rt, "jev-review", "explain the moved world", 2000);
    std::fs::write(dir.path().join("src/moved.rs"), "pub fn moved() {}\n").unwrap();
    let (moved, _) = rt.ingest_delegate_result("jev-review", &[]).unwrap();
    assert_ne!(
        moved.snap.revision, rt.snap.revision,
        "fixture: the world must actually move"
    );
    let (msg, launched) = agent_launch(&moved.tree, "jev-review", "explain the moved world");
    assert!(launched.is_none(), "a moved world must not launch");
    assert!(
        msg.contains("world moved"),
        "refusal must name the cause, got: {msg}"
    );
    let _keep = dir;
}

/// The launch submits the EXACT previewed packet bytes: the resolved
/// adapter receives one argument — the packet's canonical bytes — and
/// nothing else.
#[test]
fn launch_submits_the_exact_previewed_packet_bytes() {
    const MARKER_ENV: &str = "PHYSIS_HUD_PACKET_TEST_MARKER";
    let Some(marker) = std::env::var_os(MARKER_ENV) else {
        // Isolate PATH: other HUD tests may launch adapters on background threads.
        let original_path = std::env::var_os("PATH");
        let (bin_dir, marker) = fake_adapter_dir("jev_review");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::agent_exec::launch_submits_the_exact_previewed_packet_bytes",
                "--nocapture",
            ])
            .env("PATH", prepend_path(bin_dir.path()))
            .env(MARKER_ENV, &marker)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "isolated test failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(marker.is_file(), "isolated adapter was not invoked");
        assert_eq!(std::env::var_os("PATH"), original_path);
        return;
    };
    let (dir, rt) = fixture();
    agent_preview(&rt, "jev-review", "explain the bound launch", 2000);
    let packet = previewed_handoff("jev-review", "explain the bound launch")
        .expect("preview must arm the packet");

    let (msg, launched) = agent_launch(&rt.tree, "jev-review", "explain the bound launch");
    let (resolved, evidence) = launched.expect("a still-bound world must launch");
    assert_eq!(resolved, "jev-review");
    assert!(msg.contains("launched"), "got: {msg}");

    let submitted = std::fs::read(&marker).unwrap();
    let mut expected = packet.to_bytes();
    expected.push(b'\0');
    assert_eq!(
        submitted, expected,
        "the adapter must receive exactly the previewed packet bytes"
    );
    assert!(
        evidence.iter().any(|i| i.starts_with("status: exit:0")),
        "evidence must carry the adapter status, got: {evidence:?}"
    );
    let _keep = dir;
}

/// A launch with no armed preview refuses: the execution boundary
/// submits only bytes a preview bound, never an ad-hoc task string.
#[test]
fn launch_without_a_previewed_packet_refuses() {
    let (_dir, rt) = fixture();
    let (msg, launched) = agent_launch(&rt.tree, "jev-review", "a task that was never previewed");
    assert!(launched.is_none());
    assert!(
        msg.contains("no previewed packet"),
        "refusal must name the cause, got: {msg}"
    );
}

/// Denied authority: an adapter that is not registered (or
/// has no binary on PATH) refuses with the cause — and the
/// refusal leaves the armed card armed, so the operator can
/// install the harness and launch the same card.
#[test]
fn launch_refuses_denied_authority_and_keeps_the_card() {
    let (_dir, rt) = fixture();
    agent_preview(&rt, "no-such-adapter", "explain the authority", 2000);
    let (msg, launched) = agent_launch(&rt.tree, "no-such-adapter", "explain the authority");
    assert!(launched.is_none());
    assert!(
        msg.contains("denied authority"),
        "refusal must name the cause, got: {msg}"
    );
    assert!(
        previewed_handoff("no-such-adapter", "explain the authority").is_some(),
        "a refused launch must not consume the armed card"
    );
    let _keep = _dir;
}

/// Wrong root: a card armed in one world refuses to launch
/// against a different live world, naming the bound root.
#[test]
fn launch_refuses_when_the_card_binds_another_root() {
    let (dir, rt) = fixture();
    agent_preview(&rt, "jev-review", "explain the other root", 2000);
    let other = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(other.path().join("src")).unwrap();
    std::fs::write(other.path().join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    let rt2 = physis_runtime::Runtime::load(other.path()).unwrap();
    let (msg, launched) = agent_launch(&rt2.tree, "jev-review", "explain the other root");
    assert!(launched.is_none());
    assert!(
        msg.contains("wrong root"),
        "refusal must name the cause, got: {msg}"
    );
    assert!(
        msg.contains(rt.tree.display().to_string().as_str()),
        "refusal must name the bound root, got: {msg}"
    );
    let _keep = (dir, other);
}

/// The card digest names the exact bytes: equal packets
/// digest equal, any changed field changes the digest.
#[test]
fn card_digest_binds_the_packet_bytes() {
    let (_dir, rt) = fixture();
    agent_preview(&rt, "jev-review", "explain the digest", 2000);
    let packet =
        previewed_handoff("jev-review", "explain the digest").expect("preview must arm the card");
    let d1 = packet_digest(&packet);
    assert_eq!(d1, packet_digest(&packet.clone()));
    let mut other = packet.clone();
    other.budget = 1999;
    assert_ne!(
        d1,
        packet_digest(&other),
        "a changed field must change the digest"
    );
    let _keep = _dir;
}

/// Prepend `dir` to the process PATH.
fn prepend_path(dir: &std::path::Path) -> String {
    const PATH_SEP: &str = if cfg!(windows) { ";" } else { ":" };
    let path = std::env::var("PATH").unwrap_or_default();
    format!("{}{}{}", dir.display(), PATH_SEP, path)
}

/// A fake `jev_review` adapter on a private PATH dir that records its
/// exact argv (NUL-separated) to `marker`. The returned `TempDir`
/// guard must outlive the launch: dropping it deletes the binary.
fn fake_adapter_dir(bin_name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join(bin_name);
    let marker = dir.path().join("submitted.argv");
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nprintf '%s\\0' \"$@\" > {}\necho fake-adapter-ran\n",
            marker.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    (dir, marker)
}
