//! Live smoke test: the real GUI binary opens a window and renders frames.
//!
//! Needs a display. Run it under a virtual X server:
//!
//! ```sh
//! xvfb-run -a cargo test -p physis-gui --test live_smoke
//! ```
//!
//! Without `DISPLAY` the test reports a skip and returns, so a plain
//! `cargo test` on a headless host does not fail for an environmental reason.
//! This is a liveness check, not a pixel/eye-diff: it proves the window
//! creates, the world loads, and frames run without a panic. Visual claims
//! still need a human.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Frames the app must survive before we kill it. Two seconds is well past
/// first paint on the slowest fleet node.
const RENDER_WINDOW: Duration = Duration::from_secs(3);

#[test]
fn gui_opens_and_renders_a_window() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("skip: DISPLAY unset (wrap with `xvfb-run -a` to run live)");
        return;
    }

    // A throwaway world: one real file, so the runtime observes something.
    let root = std::env::temp_dir().join(format!("physis-gui-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create fixture root");
    std::fs::write(root.join("fixture.txt"), "hello world\n").expect("write fixture");

    let mut child = Command::new(env!("CARGO_BIN_EXE_physis-gui"))
        .arg("--path")
        .arg(&root)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn physis-gui");

    let started = Instant::now();
    // Poll so an early crash is reported quickly instead of after the window.
    let mut early: Option<std::process::ExitStatus> = None;
    while started.elapsed() < RENDER_WINDOW {
        match child.try_wait().expect("try_wait") {
            None => std::thread::sleep(Duration::from_millis(100)),
            Some(status) => {
                early = Some(status);
                break;
            }
        }
    }

    let stderr = child.stderr.take();
    match early {
        None => {
            let _ = child.kill();
            let _ = child.wait();
        }
        Some(status) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&root);
            let mut msg = String::new();
            if let Some(mut err) = stderr {
                use std::io::Read;
                let _ = err.read_to_string(&mut msg);
            }
            panic!("physis-gui exited before rendering: {status}\nstderr:\n{msg}");
        }
    }

    let _ = std::fs::remove_dir_all(&root);
}
