//! Law 7/8 discipline applied to the environment: the process environment is
//! not an invisible input to library code.
//!
//! Library code used to call `std::env::var` directly. That made the process
//! environment a process-wide singleton with two costs: two components in one
//! process could not hold different configurations, and every test that needed
//! a non-default setting had to mutate real global state behind a mutex.
//!
//! The environment is now an injectable dependency (`physis_config::env::Env`).
//! This test keeps it that way: only the provider implementation itself may
//! touch the process environment.

use std::path::{Path, PathBuf};

/// Recursively collect `.rs` files.
fn sources_under(dir: &Path) -> Vec<PathBuf> {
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

/// True when this line is inside a `#[cfg(test)]` module. Cheap heuristic:
/// tests legitimately assert against the real environment, and the rule is
/// about shipped code.
fn strip_test_only(body: &str) -> &str {
    match body.find("#[cfg(test)]") {
        Some(i) => &body[..i],
        None => body,
    }
}

#[test]
fn only_the_env_provider_reads_the_process_environment() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root");

    // The one sanctioned implementation, this test file, and the places that
    // cannot or should not take the dependency:
    //   - a build script runs before any crate in the graph is compiled;
    //   - `src/bin/` tools are operator entrypoints, not libraries;
    //   - physis-license is deliberately standalone (it ships as the
    //     commercial gate and declares no workspace deps), so pulling
    //     physis-config in to satisfy a style rule would defeat the point.
    let allowed = [
        "crates/physis-config/src/env.rs",
        "crates/physis-license/build.rs",
        "crates/physis-license/src/bin/admin.rs",
        "crates/physis-license/src/cache.rs",
        "tests/invariants/env_bounds.rs",
    ];

    let mut offenders = Vec::new();
    for group in ["crates", "apps"] {
        for src in sources_under(&root.join(group)) {
            let rel = src
                .strip_prefix(root)
                .unwrap_or(&src)
                .to_string_lossy()
                .replace('\\', "/");
            if allowed.contains(&rel.as_str()) {
                continue;
            }
            // Integration-test files are tests by definition: the whole file is
            // the test, so there is no `#[cfg(test)]` marker to find.
            if rel.contains("/tests/") || rel.ends_with("tests.rs") {
                continue;
            }
            let Ok(body) = std::fs::read_to_string(&src) else {
                continue;
            };
            for (i, line) in strip_test_only(&body).lines().enumerate() {
                let t = line.trim_start();
                if t.starts_with("//") {
                    continue;
                }
                // Reads are the coupling this test exists to prevent. Writes
                // are worse: setting an env var is a process-global mutation
                // that other components can observe, so it is banned here too.
                for needle in ["env::var", "env::set_var", "env::remove_var"] {
                    if line.contains(needle) {
                        offenders.push(format!("{rel}:{}: {}", i + 1, line.trim()));
                    }
                }
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "library code must take the environment as a dependency \
         (physis_config::env::Env), not read process-global state. \
         Add an `Env` parameter and pass Env::system() at the entrypoint.\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_provider_offers_a_non_global_implementation() {
    // The escape hatch this test depends on must actually exist: a way to
    // supply variables without touching the process.
    use physis_config::env::{from_pairs, Env};

    let a = from_pairs([("SSH_BIN", "a")]);
    let b = from_pairs([("SSH_BIN", "b")]);
    assert_eq!(a.get("SSH_BIN").as_deref(), Some("a"));
    assert_eq!(b.get("SSH_BIN").as_deref(), Some("b"));
    // A variable that exists only in the real process must not leak in.
    std::env::set_var("PHYSIS_ENV_BOUNDS_LEAK", "real");
    assert_eq!(a.get("PHYSIS_ENV_BOUNDS_LEAK"), None);
    std::env::remove_var("PHYSIS_ENV_BOUNDS_LEAK");
}
