//! Surfaces depend on capabilities, not on the whole machine.
//!
//! All three surfaces (CLI, MCP, HUD) used to reach into 11-15 workspace
//! crates each: anything `Runtime` did not expose, they imported directly. That
//! is the coupling that made every internal change a cross-surface change.
//!
//! `physis-runtime::facade` introduces the seam. This test is the guard rail:
//! it measures how wide each surface's reach actually is, so the number is
//! visible and cannot silently grow. It is deliberately a *budget* with a
//! ratchet rather than a hard allow-list — surfaces legitimately need a few
//! crates (types they name in their own output, feature-gated stacks), and
//! refusing to compile outright would just get the rule ignored.
//!
//! The direction of travel is down. Each surface's ceiling below is its
//! current count, so the next addition has to be a deliberate decision.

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

/// Distinct workspace crates a surface's code names directly.
fn crates_reached(surface_src: &Path) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for src in sources_under(surface_src) {
        // Integration tests may reach broadly; shipped code is what couples.
        let text = src.to_string_lossy().replace('\\', "/");
        if text.contains("/tests/") || text.ends_with("tests.rs") {
            continue;
        }
        let Ok(body) = std::fs::read_to_string(&src) else {
            continue;
        };
        // Only match real path usage, not the crate's own name.
        let cut = match body.find("#[cfg(test)]") {
            Some(i) => &body[..i],
            None => &body[..],
        };
        for line in cut.lines() {
            let t = line.trim_start();
            if t.starts_with("//") {
                continue;
            }
            for name in [
                "physis_kernel",
                "physis_store",
                "physis_discover",
                "physis_query",
                "physis_search",
                "physis_projection",
                "physis_reasoning",
                "physis_ontology",
                "physis_registry",
                "physis_delta",
                "physis_config",
                "physis_cognition",
                "physis_task",
                "physis_exec",
                "physis_interview",
                "physis_runtime",
                "physis_agent",
                "physis_mcp",
            ] {
                if line.contains(&format!("{name}::"))
                    && line.contains("use ")
                    && !found.contains(&name.to_string())
                {
                    found.push(name.to_string());
                }
            }
        }
    }
    found.sort();
    found
}

/// Ceilings are today's measured reach under this test's counting rule: crates
/// named by a `use` path in shipped (non-test) code. Lowering one is the win;
/// raising one must be a conscious edit to this file, which is the point.
///
/// The CLI ceiling was lowered 4 → 3 by the CLI split (a handler family moved
/// behind its own module). MCP rose 5 → 6 when the split surfaced two
/// pre-existing `std::env::var` reads in the monolithic dispatcher: they now go
/// through `physis_config::env::Env`, which is the dependency the env_bounds
/// invariant asks for. That is the trade the seam is meant to buy.
const CEILINGS: &[(&str, usize)] = &[
    // Raised 3 -> 6 when `physis demo` was added. `physis demo` drives the
    // observe/act/remember loop and names three crates the facade seam does not
    // yet surface: `physis_discover::DiscoverConfig` (observe's config is a
    // constructor, not a facade method), and `physis_store::{append_observation,
    // load_observations}` (store legs are not yet facade capabilities). The
    // lower bound is unchanged: cognition/config/search are still the pre-existing
    // reach. Lowering this again is the follow-up once `facade` gains an `observe`
    // entry point + store legs, so `demo` can route through `Runtime` alone.
    // Raised 6 -> 7 on 2026-11-07 by the claims-wallet lane: `wallet seal/verify`
    // needs `physis_kernel::RelationType::parse` for the claim predicate and the
    // runtime engine for the gate — no facade seam covers either yet.
    // Raised 7 -> 8 on 2026-12-04: the agent-session CLI (`cmd_session.rs`)
    // names `physis_agent::session` directly. That is the surface the branch
    // exists to build; `facade` has no session capability yet, so routing it
    // through `Runtime` is not possible without inventing one. Lowering this
    // again is the follow-up once the facade exposes session start/finish.
    ("apps/physis-cli", 8),
    ("crates/physis-mcp", 6),
    ("apps/physis-hud", 5),
    // The GUI was absent from this budget until 2026-10-25 — the one surface
    // that is now primary had no ceiling at all. 10 is its measured reach
    // today (`physis_runtime` + the crates whose types it names in its own
    // output: query/search/interview/kernel/config/discover/projection/
    // notebook/fleet/editor/agent/ontology/cognition/registry as `use` paths;
    // 10 of those match the counting rule). Raising it is a deliberate edit.
    ("apps/physis-gui", 10),
];

#[test]
fn surface_reach_stays_within_its_declared_budget() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root");

    let mut report = Vec::new();
    for (surface, ceiling) in CEILINGS {
        let src = root.join(surface).join("src");
        let reached = crates_reached(&src);
        report.push(format!(
            "{surface}: {} crates (ceiling {ceiling})\n    {}",
            reached.len(),
            reached.join(", ")
        ));
        assert!(
            reached.len() <= *ceiling,
            "{surface} reaches {} workspace crates, over its ceiling of {ceiling}.\n\
             Reach for the facade (physis_runtime::facade) instead of importing \
             internals, or raise the ceiling here deliberately.\n{}",
            reached.len(),
            report.join("\n")
        );
    }
}

#[test]
fn the_facade_exposes_the_capabilities_surfaces_depend_on() {
    // The escape hatch this test points at must actually exist and cover the
    // four capabilities a surface genuinely needs from the machine.
    use physis_runtime::facade::{
        Computer, ContextCompiler, DecisionService, WorldDiffer, WorldView, WorldWriter,
    };

    // Compile-time proof that Runtime satisfies every capability trait, and
    // therefore the blanket. If a trait method's signature drifts from the
    // inherent method it delegates to, this stops compiling.
    fn assert_all(rt: &physis_runtime::Runtime) {
        fn needs_computer<T: Computer>() {}
        fn needs_view<T: WorldView>() {}
        fn needs_compiler<T: ContextCompiler>() {}
        fn needs_writer<T: WorldWriter>() {}
        fn needs_differ<T: WorldDiffer>() {}
        fn needs_decision<T: DecisionService>() {}
        needs_computer::<physis_runtime::Runtime>();
        needs_view::<physis_runtime::Runtime>();
        needs_compiler::<physis_runtime::Runtime>();
        needs_writer::<physis_runtime::Runtime>();
        needs_differ::<physis_runtime::Runtime>();
        needs_decision::<physis_runtime::Runtime>();
        // Borrowed so the helper is not flagged as unused.
        let _ = rt;
    }
    // Monomorphisation proves the impls exist.
    assert_all(&physis_runtime::Runtime::load(Path::new(".")).unwrap());
}

#[test]
fn the_write_path_is_exposed_only_through_world_writer() {
    // Law 4: every mutating surface funnels through one method. This used to be
    // a tautology (`writer_methods()` returned the constant 1), so it could not
    // fail even after `record_notebook_action` was added beside `write_object`.
    // It now reads the trait's declared method names out of the source, so a
    // second way to mutate the world has to appear in this list.
    let facade = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("crates/physis-runtime/src/facade.rs");
    let text = std::fs::read_to_string(&facade).expect("facade.rs is part of this workspace");
    let start = text
        .find("pub trait WorldWriter {")
        .expect("WorldWriter trait is declared in facade.rs");
    let body = &text[start..];
    let end = body.find("\n}").expect("the trait has a closing brace");
    let mut methods: Vec<&str> = body[..end]
        .match_indices("fn ")
        .map(|(i, _)| {
            body[..end][i + 3..]
                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .next()
                .unwrap_or("")
        })
        .collect();
    methods.sort_unstable();
    // 2026-11-08: `append_observation` was added so fixtures and demos stop
    // importing `physis_store` directly (W5 seam guard). It appends provenance
    // rows — the same class as `record_notebook_action` — and cannot write,
    // overwrite or delete an object.
    assert_eq!(
        methods,
        vec![
            "append_observation",
            "record_notebook_action",
            "write_object"
        ],
        "WorldWriter is the single mutating seam: `write_object` writes file \
         content, `record_notebook_action` only logs provenance. A new method \
         here is a new way for a surface to change the world — justify it, then \
         add it to this list."
    );
}
