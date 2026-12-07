//! W5 seam guard: no surface reaches past the facade into state or execution.
//!
//! `WorldView`/`WorldWriter` exist so a change to the store or the executor
//! does not become a change in every surface. That only holds while the
//! dependency is absent, so this test fails when one comes back. It reads
//! source text (no build graph needed) and names every offending file, so the
//! failure says what to fix instead of just "assertion failed".

use std::path::Path;

/// Crates a surface must never name directly.
const FORBIDDEN: [&str; 2] = ["physis_store", "physis_exec"];

/// The one file allowed to name the store, and why.
///
/// `tms_pin_refuses_independent_casefile_and_evidence_changes` has to act as an
/// *external* writer appending to a log that a live session already holds open.
/// The facade writer belongs to that session, so it cannot produce the condition
/// the test exists to check. Any other file — including other test modules —
/// still fails this guard.
const ALLOWED: [&str; 1] = ["crates/physis-mcp/src/tests.rs"];

fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn surfaces_import_neither_store_nor_executor() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let surfaces = [
        root.join("apps/physis-cli/src"),
        root.join("apps/physis-hud/src"),
        root.join("apps/physis-gui/src"),
        root.join("crates/physis-mcp/src"),
    ];

    let mut offenders: Vec<String> = Vec::new();
    for dir in &surfaces {
        let mut files = Vec::new();
        rust_files(dir, &mut files);
        for file in files {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            for line in text.lines() {
                let line = line.trim();
                // Only real import statements; docs mention these crates on purpose.
                if !line.starts_with("use ")
                    && !line.contains("use physis_store::")
                    && !line.contains("use physis_exec::")
                {
                    continue;
                }
                if FORBIDDEN
                    .iter()
                    .any(|c| line.contains(&format!("use {c}::")))
                {
                    let rel = file.strip_prefix(&root).unwrap_or(&file);
                    let rel = rel.display().to_string();
                    if !ALLOWED.contains(&rel.as_str()) {
                        offenders.push(format!("{rel}: {line}"));
                    }
                }
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "surfaces must go through physis_runtime::facade (WorldView/WorldWriter); \
         found {} direct import(s):\n{}",
        offenders.len(),
        offenders.join("\n")
    );
}
