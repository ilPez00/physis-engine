//! Scale experiment dogfood: relation census + scale signatures over
//! physis-next itself. `#[ignore]`d — run:
//!   cargo test -p physis-runtime --test scale_dogfood -- --ignored --nocapture
//!
//! Prints the comparable (workspace-internal) measurement, the legacy
//! all-dependency figures for history, and the control hierarchies side by
//! side. Model-free, network-free, deterministic.

use physis_discover::DiscoverConfig;
use physis_kernel::RelationType;
use physis_projection::{
    control_flipped_direction, control_shuffled_containment, lift, observed_crate_deps_scoped,
    owner_crate, signature_for, workspace_packages,
};
use physis_query::build_snapshot;
use std::collections::BTreeMap;

fn head() -> String {
    std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".into())
}

#[test]
#[ignore]
fn scale_census_on_physis_next_itself() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let disc = physis_discover::discover_tree(&root, &DiscoverConfig::default());
    let snap = build_snapshot(&disc.observations, None, Some(root.clone()));

    // Census: what exists at which scale.
    let mut by_pred: BTreeMap<String, (usize, usize)> = BTreeMap::new(); // pred → (edges, inter-crate)
    for e in &snap.edges {
        let entry = by_pred
            .entry(e.predicate.as_str().to_string())
            .or_insert((0, 0));
        entry.0 += 1;
        if let (Some(s), Some(t)) = (owner_crate(&e.source.0), owner_crate(&e.target.0)) {
            if s != t {
                entry.1 += 1;
            }
        }
    }
    println!(
        "\nrev {} · relation census over {} ({} edges):",
        head(),
        root.display(),
        snap.edges.len()
    );
    for (p, (n, inter)) in &by_pred {
        println!("  {p:<14} {n:>5} edges   {inter:>4} inter-crate");
    }

    // Observed manifest layer, split into comparable and external parts.
    let scoped = observed_crate_deps_scoped(&snap);
    let ws = workspace_packages(&snap);
    println!(
        "\nobserved cargo crate edges: {} total · {} workspace-comparable · {} external",
        scoped.all.len(),
        scoped.workspace.len(),
        scoped.external.len()
    );
    println!("workspace member packages: {}", ws.len());
    let mut external: Vec<&str> = scoped.external.iter().map(|e| e.target.as_str()).collect();
    external.sort();
    external.dedup();
    println!(
        "distinct external observed targets (never liftable from source): {}",
        external.len()
    );

    // Signatures: real hierarchy, explicit denominators, legacy figures kept.
    println!(
        "\n{:<10} {:<18} {:>6} {:>8} {:>6} {:>7} {:>7} {:>5} {:>5} {:>5} {:>7} {:>6} {:>6}",
        "relation",
        "transition",
        "lower",
        "liftable",
        "lifted",
        "cmp",
        "all",
        "P",
        "R",
        "F1",
        "agree*",
        "comp",
        "comp*"
    );
    println!("(* legacy denominators: agreement = overlap/all-observed, comp* = lower/lifted)");
    for p in [
        RelationType::Imports,
        RelationType::DependsOn,
        RelationType::Calls,
        RelationType::ChangedIn,
    ] {
        let s = signature_for(&snap, p);
        println!(
            "{:<10} {:<18} {:>6} {:>8} {:>6} {:>7} {:>7} {:>5.2} {:>5.2} {:>5.2} {:>7.2} {:>6.2} {:>6.2}",
            s.relation, s.scale_transition, s.file_edges, s.lower_edges_liftable,
            s.crate_edges_lifted, s.observed_comparable, s.crate_edges_observed,
            s.precision, s.recall, s.f1, s.agreement, s.compression, s.compression_all_lower
        );
        println!("           unsupported_observed {} · false_lifted {} · excluded_lower {} · breakpoint {}",
            s.unsupported_observed, s.false_lifted, s.excluded_lower_edges,
            s.breakpoint.unwrap_or("?"));
    }

    // Controls: same measurement, same axes. Real must beat them.
    let real = signature_for(&snap, RelationType::Imports);
    let shuffled = control_shuffled_containment(&snap, 1);
    let flipped = control_flipped_direction(&snap, 1);
    println!("\nIMPORTS control comparison (comparable axes):");
    for (name, s) in [
        ("real", &real),
        ("shuffled-crate-assignment", &shuffled),
        ("flipped-direction", &flipped),
    ] {
        println!(
            "  {name:<26} P {:.2} · R {:.2} · F1 {:.2} · lifted {} · cmp {}",
            s.precision, s.recall, s.f1, s.crate_edges_lifted, s.crate_edges_observed
        );
    }

    // Lifted IMPORTS edges with manifest corroboration, support-descending.
    let mut lifted = lift(&snap, RelationType::Imports);
    lifted.sort_by_key(|a| std::cmp::Reverse(a.support));
    let corroborated: std::collections::BTreeSet<(String, String)> = scoped
        .workspace
        .iter()
        .map(|e| (e.source.clone(), e.target.clone()))
        .collect();
    println!("\ntop lifted IMPORTS (file→package evidence, support, manifest corroboration):");
    for e in lifted.iter().take(10) {
        let hit = if corroborated.contains(&(e.source.clone(), e.target.clone())) {
            "yes"
        } else {
            "no"
        };
        println!(
            "  {} -> {}  support {:>3}  corroborated {}",
            e.source, e.target, e.support, hit
        );
    }

    // The measured self-similarity is bounded: real must beat the control.
    assert!(!by_pred.is_empty(), "census must observe edges");
    assert!(
        real.precision > shuffled.precision && real.f1 > shuffled.f1,
        "real hierarchy must beat the shuffled control: real P {:.2} F1 {:.2} vs shuffled P {:.2} F1 {:.2}",
        real.precision, real.f1, shuffled.precision, shuffled.f1
    );
}
