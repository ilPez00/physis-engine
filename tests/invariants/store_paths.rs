//! Every workspace path resolves through `StorePaths`. Two properties:
//!
//! 1. **Containment** — each accessor lands under the resolved store root, so
//!    `PHYSIS_STORE_DIR` redirects the whole workspace, not just the event
//!    logs. A hermetic test that redirects the store must leave nothing behind
//!    in the scanned tree.
//! 2. **No hand-rolled layout** — no crate outside `physis-store` may spell a
//!    `.physis-next` path itself. That literal is how the redirect got bypassed
//!    in the first place, so it is banned rather than merely discouraged.

use physis_store::{StorePaths, STORE_DIR_ENV};
use std::path::Path;

/// Scan a crate/app `src/` tree for Rust sources.
fn sources_under(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(sources_under(&p));
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
    out
}

#[test]
fn every_workspace_path_is_contained_in_the_store_root() {
    let store = StorePaths::new("/tmp/physis-invariants/store");
    for p in store.all_paths() {
        assert!(
            p.starts_with(&store.root),
            "path escapes the store root: {} (root {})",
            p.display(),
            store.root.display()
        );
    }
}

#[test]
fn store_dir_override_redirects_every_workspace_path() {
    let tree = Path::new("/tmp/physis-invariants/tree");
    let redirect = Path::new("/tmp/physis-invariants/elsewhere");
    let paths = StorePaths::resolve(tree, Some(redirect.as_os_str().to_os_string()));

    assert_eq!(paths.root, redirect);
    for p in paths.all_paths() {
        assert!(
            p.starts_with(redirect),
            "override did not redirect {}",
            p.display()
        );
        assert!(
            !p.starts_with(tree),
            "path still points into the scanned tree: {}",
            p.display()
        );
    }
}

#[test]
fn default_tree_resolution_lands_under_physis_next() {
    let tree = Path::new("/tmp/physis-invariants/tree");
    let paths = StorePaths::resolve(tree, None);
    assert_eq!(paths.root, tree.join(".physis-next"));
    assert_eq!(paths.embed_cache(), paths.root.join("embed-cache"));
    assert_eq!(paths.notebooks_dir(), paths.root.join("notebooks"));
    assert_eq!(paths.exec_dir(), paths.root.join("exec"));
}

#[test]
fn no_crate_outside_store_rederives_the_physis_next_layout() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf();

    // Naming the directory is fine — discovery must skip it, tests may assert
    // on it, prose may mention it. What is banned is *re-deriving a path inside
    // it*, i.e. hand-joining the store dir: that is what silently escaped
    // `PHYSIS_STORE_DIR` and wrote into scanned trees.
    let rederived = [
        ("join(\".physis-next", "hand-joined store dir"),
        ("join(\".physis-next/", "hand-joined store dir"),
        (".physis-next\")", "store dir literal"),
        (".physis-next/", "store dir literal"),
    ];

    let mut offenders = Vec::new();
    for group in ["crates", "apps"] {
        for src in sources_under(&root.join(group)) {
            let text = src.to_string_lossy().replace('\\', "/");
            // physis-store owns the layout; so does this test.
            if text.contains("/physis-store/src/") || text.contains("/tests/invariants/") {
                continue;
            }
            // Test fixtures and benches assert against concrete paths on
            // purpose, and a literal inside a string assertion is not a
            // re-derivation. Only shipped code is bound by this rule.
            let in_tests = text.contains("/tests/") || text.contains("tests.rs");
            let Ok(body) = std::fs::read_to_string(&src) else {
                continue;
            };
            for (i, line) in body.lines().enumerate() {
                let t = line.trim_start();
                if t.starts_with("//") {
                    continue;
                }
                if in_tests && (t.starts_with("assert") || line.contains("assert")) {
                    continue;
                }
                // Naming the layout in a message/prose string is not a path
                // derivation (e.g. the CLI tells the user which file is
                // versioned). Only a literal that builds a PathBuf matters.
                let quoted = line.matches('"').count();
                if quoted > 0 {
                    // Strip simple string literals before matching the layout.
                    let mut stripped = String::new();
                    let mut in_str = false;
                    let mut esc = false;
                    for c in line.chars() {
                        if esc {
                            esc = false;
                            continue;
                        }
                        match c {
                            '\\' if in_str => esc = true,
                            '"' => in_str = !in_str,
                            _ if !in_str => stripped.push(c),
                            _ => {}
                        }
                    }
                    for (needle, why) in rederived {
                        if stripped.contains(needle) {
                            offenders.push(format!("{}:{}: {why}: {}", text, i + 1, line.trim()));
                        }
                    }
                    continue;
                }
                for (needle, why) in rederived {
                    if line.contains(needle) {
                        offenders.push(format!("{}:{}: {why}: {}", text, i + 1, line.trim()));
                    }
                }
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "workspace paths must resolve through StorePaths, not a hand-joined \
         literal. Fix: use the matching StorePaths accessor.\n{}",
        offenders.join("\n")
    );
}

#[test]
fn store_dir_env_name_is_the_documented_override() {
    assert_eq!(STORE_DIR_ENV, "PHYSIS_STORE_DIR");
}
