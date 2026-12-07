//! Scan a repository, fold the graph, and report what actually resolved.
//!
//! The scanner emits a CALLS edge per syntactic call site; whether any of them
//! bind to a real caller symbol is a separate question, answered by
//! `resolve_pending_calls`. Counting emitted edges would overstate coverage,
//! because a bare name that no file defines resolves to nothing — and that
//! withholding is the behaviour we want. This prints the resolved count, so
//! the language claim rests on edges a buyer could actually be shown.
use physis_discover::{discover_tree, DiscoverConfig};
use physis_kernel::relation::RelationType;
use physis_query::build_snapshot;

fn main() {
    let root = std::env::args()
        .nth(1)
        .expect("usage: caller_probe <repo> [max_files] [--exclude <glob>]...");
    let mut cfg = DiscoverConfig::default();
    let mut args = std::env::args().skip(2);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--exclude" => match args.next() {
                Some(glob) => cfg.excludes.push(glob),
                None => panic!("--exclude needs a glob"),
            },
            other => match other.parse() {
                Ok(n) => cfg.max_files = n,
                Err(_) => panic!("unexpected argument {other}"),
            },
        }
    }
    let d = discover_tree(std::path::Path::new(&root), &cfg);
    let snap = build_snapshot(
        &d.observations,
        Some("probe".into()),
        Some(std::path::PathBuf::from(&root)),
    );

    let emitted = d
        .observations
        .iter()
        .filter(|o| o.subject.starts_with("rel|CALLS|"))
        .count();
    let calls = snap
        .edges
        .iter()
        .filter(|e| e.predicate == RelationType::Calls)
        .count();
    let symbols = snap
        .entities
        .keys()
        .filter(|k| k.starts_with("symbol:"))
        .count();

    println!(
        "emitted_call_edges={emitted} resolved_call_edges={calls} symbols={symbols} files={} tree_sitter_files={} max_files={} excludes={} truncated={}",
        d.files,
        d.parsed_files,
        cfg.max_files,
        cfg.excludes.len(),
        d.truncated
    );

    // Who calls what, for the most-called symbols. This is the sentence the
    // product sells, so it is printed rather than summarised.
    let mut counts: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for e in snap
        .edges
        .iter()
        .filter(|e| e.predicate == RelationType::Calls)
    {
        counts
            .entry(e.target.0.clone())
            .or_default()
            .push(e.source.0.clone());
    }
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
    for (callee, callers) in ranked.into_iter().take(8) {
        println!("  {callee} <- {} callers", callers.len());
        for c in callers.iter().take(3) {
            println!("      {c}");
        }
    }
}
