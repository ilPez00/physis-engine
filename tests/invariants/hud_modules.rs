//! HUD module boundaries are one-way and must stay that way.
//!
//! The feature modules — `editor`, `notebook`, `focus`, `lens`, `interview`,
//! `textbox` — hold the interesting logic. `app` holds `Hud` state and the run
//! loop. If a feature module starts reading `Hud` state, the two fuse: the
//! module can no longer be tested without constructing the whole application,
//! which is exactly what happened (the editor took a `&Hud` purely to satisfy
//! the `HudModule` render signature and never read a field of it).
//!
//! So: a feature module may depend on `app` for *shared vocabulary* — the
//! colour constants and the state type named in a trait signature — but it
//! must not read `Hud` fields. That is the line worth keeping, and it is
//! asserted here rather than left to review.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// Feature modules, and the app items each is allowed to name.
/// Modules that stay inside the HUD. `notebook` is absent because it became
/// its own workspace crate (`physis-notebook`) — a module list still claiming
/// it was here would be a lie the compiler no longer catches.
const FEATURE_MODULES: &[&str] = &["focus", "lens", "interview", "textbox"];

/// State-owning modules. Only `app` may hold `Hud` fields; the rest may only
/// take `&Hud` where a trait signature demands it.
const APP: &str = "apps/physis-hud/src/app.rs";

#[test]
fn only_app_defines_the_hud_state() {
    let others: Vec<&str> = FEATURE_MODULES
        .iter()
        .filter(|m| **m != "app")
        .copied()
        .collect();
    assert!(
        !others.is_empty(),
        "the feature-module list is empty — the invariant would pass vacuously"
    );

    // `struct Hud {` may only be *defined* in app.rs.
    let app = read(APP);
    assert!(
        app.contains("struct Hud {"),
        "Hud must still be defined in app.rs"
    );

    for m in FEATURE_MODULES {
        let src = read(&format!("apps/physis-hud/src/{m}.rs"));
        assert!(
            !src.contains("struct Hud {"),
            "{m}.rs defines a second Hud — the state type must have one home"
        );
    }
}

#[test]
fn feature_modules_do_not_read_hud_state() {
    // A feature module may name `Hud` in a signature. It may not read a field
    // off one: `hud.field` is the coupling that makes the module untestable
    // without the whole application.
    //
    // `views` and `event` are exempt by design: they *are* the presentation and
    // dispatch layers, so reading state is their job.
    for m in FEATURE_MODULES {
        let src = read(&format!("apps/physis-hud/src/{m}.rs"));
        for line in src.lines() {
            let t = line.trim();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            // `hud.<field>` — a read of application state.
            for field in [
                "hud.tab",
                "hud.rt",
                "hud.scroll",
                "hud.focus",
                "hud.nb",
                "hud.editor",
                "hud.cognition",
                "hud.interview",
                "hud.edge_filter",
                "hud.scale_",
                "hud.graph_sel",
                "hud.magic_status",
                "hud.cfg_",
            ] {
                assert!(
                    !line.contains(field),
                    "{m}.rs reads application state (`{field}`). A feature module \
                     must not depend on Hud state — that coupling is what made the \
                     editor untestable on its own. Line: {t}"
                );
            }
        }
    }
}

#[test]
fn presentation_and_dispatch_may_read_state() {
    // The inverse assertion, so the rule above cannot be satisfied by gutting
    // the two layers that legitimately need state.
    let views = read("apps/physis-hud/src/views.rs");
    assert!(
        views.contains("hud.tab") || views.contains("hud.rt"),
        "views.rs must still read Hud state — it is the presentation layer"
    );
    let event = read("apps/physis-hud/src/event.rs");
    assert!(
        event.contains("hud.tab"),
        "event.rs must still read Hud state — it is the dispatch layer"
    );
}

#[test]
fn the_hud_crate_is_a_library_not_a_binary_only_crate() {
    // Everything above is only checkable because the modules are importable.
    // With a binary-only crate the bin compiles a second copy of every module,
    // so the tests would run against code the shipped binary never executes.
    let manifest = read("apps/physis-hud/Cargo.toml");
    assert!(
        manifest.contains("[lib]"),
        "physis-hud must declare a [lib] target so its modules are real \
         boundaries rather than copies compiled into the binary"
    );

    let main_rs = read("apps/physis-hud/src/main.rs");
    for m in FEATURE_MODULES {
        assert!(
            !main_rs.contains(&format!("mod {m};")),
            "main.rs declares `mod {m};` — the binary must not compile its own \
             copy of a module the library already owns"
        );
    }
}

#[test]
fn the_extracted_crates_are_workspace_members_with_their_own_tests() {
    // The point of extracting these was that they could be tested without the
    // HUD. That is only true if each is a real crate carrying its own tests —
    // either an inline `#[cfg(test)] mod tests` or a sibling `tests.rs` wired
    // up with `mod tests;`.
    for dir in [
        "crates/physis-notebook",
        "crates/physis-editor",
        "crates/physis-hud-module",
    ] {
        let name = dir.trim_start_matches("crates/");
        assert!(
            root().join(dir).join("Cargo.toml").exists(),
            "{name} must be a real workspace crate, not a HUD module"
        );
        let src = dir.to_string();
        let lib = read(&format!("{src}/src/lib.rs"));
        let has_inline_tests = lib.contains("#[cfg(test)]\nmod tests {");
        let has_test_file =
            lib.contains("mod tests;") && root().join(dir).join("src/tests.rs").exists();
        assert!(
            has_inline_tests || has_test_file,
            "{name} must carry its own tests — extracting it was for \
             testability without the terminal"
        );
        // Only code counts: a doc comment naming the coupling it removed is
        // the point, not a violation. `physis_hud_module` is a legitimate
        // dependency — it is the trait, not the application — so the check
        // looks for the app crate and its modules.
        let code_has_hud_ref = lib
            .lines()
            .filter(|l| {
                let t = l.trim();
                !t.starts_with("//") && !t.starts_with("///") && !t.starts_with("//!")
            })
            .any(|l| {
                l.contains("crate::app")
                    || l.contains("physis_hud::")
                    || l.contains("crate::modules")
                    || l.contains("crate::views")
                    || l.contains("crate::event")
            });
        assert!(
            !code_has_hud_ref,
            "{name} must not reach back into the HUD in code"
        );
    }

    // And the workspace knows about them.
    let manifest = read("Cargo.toml");
    for name in ["physis-notebook", "physis-editor", "physis-hud-module"] {
        assert!(
            manifest.contains(&format!("\"crates/{name}\"")),
            "{name} must be a workspace member, or it never compiles under `just ci`"
        );
    }
}

#[test]
fn app_is_no_longer_the_test_suite() {
    // app.rs was 3,585 lines, two thirds of it tests. It is now production
    // code only, with tests grouped by feature under src/tests/.
    let app = read(APP);
    assert!(
        !app.contains("#[cfg(test)]"),
        "app.rs still carries tests — they belong in src/tests/, grouped by feature"
    );
    let tests_mod = read("apps/physis-hud/src/tests/mod.rs");
    for group in [
        "editor", "notebook", "graph", "scale", "shell", "textbox", "render",
    ] {
        assert!(
            tests_mod.contains(&format!("mod {group};")),
            "src/tests/ is missing the `{group}` group"
        );
    }
}
