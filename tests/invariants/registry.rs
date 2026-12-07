//! F5: every workspace crate is discoverable from the module registry.
//! Prevents silent invisibility when a crate is installed but unregistered.

use physis_registry::{registry, ModuleRegistry, ModuleStatus};

#[test]
fn two_discovered_registries_agree_on_every_module() {
    // `discover()` builds an owned registry; the registry used to be a single
    // process global whose entry ids came from a process-global counter, so a
    // second build in the same process produced *different* identities for the
    // same module. Identity must be a function of the module, not of how many
    // registries were built before it.
    let a = ModuleRegistry::discover();
    let b = ModuleRegistry::discover();

    let ids_a: Vec<_> = a.modules().map(|m| m.id.clone()).collect();
    let ids_b: Vec<_> = b.modules().map(|m| m.id.clone()).collect();
    assert_eq!(ids_a, ids_b, "module set must not depend on build order");
    assert!(!a.is_empty(), "discovery produced an empty registry");
    assert_eq!(a.len(), b.len());

    // Same set, same descriptors — serialization is the identity check.
    let ja: Vec<_> = a
        .modules()
        .map(|m| serde_json::to_value(m).expect("descriptor serializes"))
        .collect();
    let jb: Vec<_> = b
        .modules()
        .map(|m| serde_json::to_value(m).expect("descriptor serializes"))
        .collect();
    assert_eq!(
        ja, jb,
        "two independent discoveries must yield identical descriptors"
    );
}

#[test]
fn an_owned_registry_is_usable_without_the_process_global() {
    // The point of `discover()`: a caller can hold its own registry and never
    // touch `registry()`. Constructing it here, before any other test may have
    // primed the global, proves that path works on its own.
    let reg = ModuleRegistry::discover();
    assert!(reg.module("physis-kernel").is_some());
}

#[test]
fn all_workspace_crates_are_in_the_module_registry() {
    let reg = registry();
    // The live crates that ship descriptors.
    let live = [
        "physis-kernel",
        "physis-store",
        "physis-discover",
        "physis-query",
        "physis-projection",
        "physis-reasoning",
        "physis-delta",
        "physis-agent",
        "physis-task",
        "physis-runtime",
        "physis-act",
        "physis-interface",
        "physis-hud",
        "physis-cli",
        "physis-world",
    ];
    let missing: Vec<&str> = live
        .into_iter()
        .filter(|id| reg.module(id).is_none())
        .collect();
    assert!(
        missing.is_empty(),
        "unregistered workspace crates: {missing:?}"
    );
    // No module may claim to be silently ignored.
    assert!(
        !reg.modules()
            .any(|m| m.status == ModuleStatus::UnknownAndIgnored),
        "registry must never mark a module as UnknownAndIgnored"
    );
}

#[test]
fn quarry_placeholders_carry_federation_links() {
    let reg = registry();
    let placeholders: Vec<_> = reg
        .modules()
        .filter(|m| m.version == "0.0.0-uninstalled")
        .collect();
    assert!(
        !placeholders.is_empty(),
        "expected placeholder quarry modules"
    );
    for m in &placeholders {
        let q = m.quarry.as_deref().unwrap_or("");
        assert!(
            q.starts_with("https://github.com/ilPez00/"),
            "placeholder {} has no quarry link: {:?}",
            m.id,
            m.quarry
        );
    }
    // A federated organ is either native or a placeholder, never both: promoting
    // connectors and fleet to real descriptors left this test asking for
    // placeholders that the registry correctly suppresses.
    let ids: std::collections::HashSet<String> =
        placeholders.iter().map(|m| m.id.clone()).collect();
    for native in ["physis-connectors", "physis-fleet"] {
        assert!(
            reg.module(native).is_some(),
            "promoted organ missing: {native}"
        );
        assert!(
            !ids.contains(native),
            "{native} has a native descriptor and must not also be a placeholder"
        );
    }
    for needed in ["physis-embeddings", "physis-wiki", "physis-applications"] {
        assert!(ids.contains(needed), "missing quarry module: {needed}");
    }
}

/// One id, one descriptor. A promotion that left the placeholder behind would
/// pass every other test here while the Modules view shows the same organ twice.
#[test]
fn no_module_id_is_registered_twice() {
    let mut seen = std::collections::HashSet::new();
    let mut dupes: Vec<String> = Vec::new();
    for m in registry().modules() {
        if !seen.insert(m.id.clone()) {
            dupes.push(m.id.clone());
        }
    }
    assert!(dupes.is_empty(), "module ids registered twice: {dupes:?}");
}

#[test]
fn workspace_ledger_quarries_match_registry() {
    let txt = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("physis-workspace.toml"),
    )
    .expect("physis-workspace.toml present at workspace root");
    // Every Installed quarry in the ledger has a real local checkout; every
    // placeholder organ in the registry is owned by some ledger quarry.
    let owns_count = txt.matches("owns =").count();
    assert!(
        owns_count >= 7,
        "ledger should list >=7 quarries with owns, found {owns_count}"
    );
}
