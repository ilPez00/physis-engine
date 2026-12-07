//! Hypothesis store: append-able JSONL of physis-reasoning Hypotheses at
//! `<root>/.physis-next/hypotheses.jsonl`. Storage plumbing only — the
//! reasoning semantics (evidence polarity, fitness, revisions) live in
//! physis-reasoning.

use std::path::Path;

use anyhow::Context;
use physis_reasoning::Hypothesis;

pub fn path(root: &Path) -> std::path::PathBuf {
    physis_store::StorePaths::for_tree(root).hypotheses()
}

pub fn load(root: &Path) -> Vec<Hypothesis> {
    let p = path(root);
    let Ok(f) = std::fs::File::open(&p) else {
        return Vec::new();
    };
    use std::io::{BufRead, BufReader};
    BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(&l).ok())
        .collect()
}

pub fn save_all(root: &Path, items: &[Hypothesis]) -> anyhow::Result<()> {
    let p = path(root);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let mut out = String::new();
    for h in items {
        out.push_str(&serde_json::to_string(h)?);
        out.push('\n');
    }
    std::fs::write(&p, out)?;
    Ok(())
}
