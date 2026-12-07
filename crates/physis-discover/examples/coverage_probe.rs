//! Print what one scan actually sees in a repository, per language.
//!
//! A coverage claim with no number behind it is a slogan. This prints the real
//! parsed-file counts, the real definitions and the real call edges, so the
//! language-coverage statement in the docs can be checked rather than believed.
use physis_discover::{discover_tree, DiscoverConfig};

fn main() {
    let root = std::env::args().nth(1).expect(
        "usage: coverage_probe <repo> [max_files] [--missing-receipts] [--exclude <glob>]...",
    );
    // The file cap is part of the measurement, not a detail: a run that hit it
    // is a truncated corpus, and a truncated corpus understates every count.
    let mut cfg = DiscoverConfig::default();
    let mut missing_receipts = false;
    let mut args = std::env::args().skip(2);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--missing-receipts" => missing_receipts = true,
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
    println!(
        "files={} rust={} tree_sitter_files={} by_language={:?}",
        d.files, d.rust_files, d.parsed_files, d.code_files_by_language
    );
    let mut out: Vec<&str> = d.observations.iter().map(|o| o.subject.as_str()).collect();
    out.sort();
    for s in out {
        println!("  {s}");
    }
    // The honest coverage number. A file only earns a receipt when it parsed
    // without a single ERROR node, and the receipt is what licenses
    // relationship tombstones — so "parsed" and "read completely enough to
    // conclude an edge is gone" are different claims and are counted apart.
    let receipts = d
        .observations
        .iter()
        .filter(|o| o.subject.starts_with("relations-scanned:"))
        .count();
    let defs = d
        .observations
        .iter()
        .filter(|o| o.subject.contains('#') && !o.subject.contains("relations-scanned:"))
        .count();
    let edges = d
        .observations
        .iter()
        .filter(|o| o.subject.starts_with("rel|CALLS|"))
        .count();
    // Two different universes, so they are named apart: `tree_sitter_files` is
    // what went through a tree-sitter grammar, `clean_parse_receipts` counts the
    // `relations-scanned:` receipts, which include the Rust/syn path. There is
    // no honest `errored` count here: a file that never reached a grammar is not
    // a parse error, and the discover result does not expose per-file ERROR
    // nodes.
    println!(
        "SUMMARY files={} max_files={} truncated={} excludes={} tree_sitter_files={} clean_parse_receipts={} definitions={} call_edges={}",
        d.files, cfg.max_files, d.truncated, cfg.excludes.len(), d.parsed_files, receipts, defs, edges
    );

    // A code file with no receipt is a file whose relations were not concluded.
    // Naming it replaces "one of them did not parse" with the actual path, and
    // the two possible causes stay distinguishable downstream: a file above
    // `max_bytes_per_file` was never read, one below it that still has no
    // receipt was refused by its grammar.
    if missing_receipts {
        let scanned: std::collections::BTreeSet<&str> = d
            .observations
            .iter()
            .filter_map(|o| o.subject.strip_prefix("relations-scanned:"))
            .collect();
        let mut miss: Vec<&str> = d
            .observations
            .iter()
            .filter_map(|o| o.subject.strip_prefix("file:"))
            .filter(|rel| rel.ends_with(".rs") || physis_discover::language_of(rel).is_some())
            .filter(|rel| !scanned.contains(rel))
            .collect();
        miss.sort_unstable();
        miss.dedup();
        println!("MISSING_RECEIPTS {}", miss.len());
        for rel in miss {
            println!("  missing {rel}");
        }
    }
}
