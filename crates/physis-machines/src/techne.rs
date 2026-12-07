//! techne — the codebase machine.
//!
//! Perceive a scanned repo (paths plus import lines); reduce to **capabilities**
//! — what a file is *for*, not where it lives — and a module dependency graph;
//! elaborate by tracing impact: what breaks if this changes.
//!
//! The primitive is the capability, not the file. A single file is a leaf: it
//! cannot be elaborated on.
//!
//! This overlaps the structural discovery this tree already does. The concept
//! kept here is the *capability* bucket and the reverse-reachability impact
//! answer, both of which are pure and testable without a store.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use physis_kernel::Observation;

use crate::{primitive, Coherence};

/// One scanned source file: its path and the lines that matter (imports).
#[derive(Debug, Clone)]
pub struct SourceFile {
    pub path: String,
    pub lines: Vec<String>,
}

/// A group of files serving one purpose.
#[derive(Debug, Clone, PartialEq)]
pub struct Capability {
    pub name: String,
    /// Sorted.
    pub files: Vec<String>,
}

/// Keyword → capability. First match wins, so the more specific keyword goes
/// first in each row's intent order; unmatched files are `misc`.
const CAP_RULES: &[(&str, &str)] = &[
    ("auth", "authentication"),
    ("login", "authentication"),
    ("token", "authentication"),
    ("embed", "embedding"),
    ("vector", "embedding"),
    ("search", "retrieval"),
    ("index", "retrieval"),
    ("query", "retrieval"),
    ("store", "storage"),
    ("db", "storage"),
    ("persist", "storage"),
    ("web", "surface"),
    ("http", "surface"),
    ("api", "surface"),
    ("ui", "surface"),
    ("render", "surface"),
    ("test", "verification"),
    ("probe", "verification"),
    ("gate", "verification"),
    ("machine", "machines"),
    ("graph", "machines"),
];

fn capability_of(path: &str) -> &'static str {
    let p = path.to_lowercase();
    for (kw, cap) in CAP_RULES {
        if p.contains(kw) {
            return cap;
        }
    }
    "misc"
}

/// The module a path defines. `src/embed/clip.rs` → `clip`. A module-root file
/// (`mod.rs`, `__init__.py`, `index.ts`) names its **parent directory**, matching
/// how the language resolves it.
pub fn module_of(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let file = parts.last().copied().unwrap_or(path);
    let stem = file
        .trim_end_matches(".rs")
        .trim_end_matches(".py")
        .trim_end_matches(".ts");
    if matches!(stem, "mod" | "__init__" | "index") && parts.len() >= 2 {
        return parts[parts.len() - 2].to_string();
    }
    stem.to_string()
}

/// Cluster files into capabilities, sorted and stable.
pub fn classify_capabilities(files: &[SourceFile]) -> Vec<Capability> {
    let mut buckets: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for f in files {
        buckets
            .entry(capability_of(&f.path))
            .or_default()
            .push(f.path.clone());
    }
    buckets
        .into_iter()
        .map(|(name, mut files)| {
            files.sort();
            Capability {
                name: name.to_string(),
                files,
            }
        })
        .collect()
}

/// Candidate module names in an import-ish line.
fn referenced_modules(line: &str) -> Vec<String> {
    let l = line.trim();
    let mut out = Vec::new();
    if let Some(rest) = l.strip_prefix("use crate::") {
        for seg in rest.trim_end_matches(';').split("::") {
            let s = seg
                .trim()
                .trim_matches(|c| c == '{' || c == '}' || c == ' ');
            if !s.is_empty() && s.chars().next().is_some_and(|c| c.is_lowercase()) {
                out.push(s.to_string());
            }
        }
    } else if let Some(rest) = l.strip_prefix("from ") {
        if let Some(m) = rest.split_whitespace().next() {
            out.push(
                m.trim_start_matches('.')
                    .split('.')
                    .next()
                    .unwrap_or(m)
                    .to_string(),
            );
        }
    } else if let Some(rest) = l.strip_prefix("import ") {
        if let Some(m) = rest.split_whitespace().next() {
            out.push(m.split('.').next().unwrap_or(m).to_string());
        }
    }
    out
}

/// Module dependency edges `(from, to)`. Only edges whose target is a known
/// module are kept; external dependencies are dropped, not guessed.
pub fn dependency_edges(files: &[SourceFile]) -> Vec<(String, String)> {
    let known: HashSet<String> = files.iter().map(|f| module_of(&f.path)).collect();
    let mut edges = Vec::new();
    let mut seen = HashSet::new();
    for f in files {
        let from = module_of(&f.path);
        for line in &f.lines {
            for target in referenced_modules(line) {
                if target != from && known.contains(&target) {
                    let key = (from.clone(), target);
                    if seen.insert(key.clone()) {
                        edges.push(key);
                    }
                }
            }
        }
    }
    edges
}

/// Transitive dependents of `target` — "what breaks if this changes".
pub fn impact_of(edges: &[(String, String)], target: &str) -> Vec<String> {
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    for (from, to) in edges {
        reverse.entry(to.as_str()).or_default().push(from.as_str());
    }
    let mut out = Vec::new();
    let mut seen: HashSet<&str> = HashSet::from([target]);
    let mut queue: VecDeque<&str> = VecDeque::from([target]);
    while let Some(m) = queue.pop_front() {
        for &d in reverse.get(m).into_iter().flatten() {
            if seen.insert(d) {
                out.push(d.to_string());
                queue.push_back(d);
            }
        }
    }
    out.sort();
    out
}

/// One observation per capability. A capability with dependencies reaching into
/// it is load-bearing; one nothing points at is a leaf until proven otherwise.
pub fn observations(files: &[SourceFile]) -> Vec<Observation> {
    let edges = dependency_edges(files);
    classify_capabilities(files)
        .into_iter()
        .map(|c| {
            let cohesion: Coherence = if c.files.len() > 1 { 1 } else { 0 };
            let depends_on = edges
                .iter()
                .filter(|(from, _)| c.files.iter().any(|f| module_of(f) == *from))
                .count();
            primitive(
                "techne",
                "capability",
                &c.name,
                cohesion,
                format!(
                    "capability: {} ({} files, {depends_on} dependency edges)",
                    c.name,
                    c.files.len()
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str, lines: &[&str]) -> SourceFile {
        SourceFile {
            path: path.to_string(),
            lines: lines.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn files_cluster_into_capabilities() {
        let files = vec![
            f("src/auth/login.rs", &[]),
            f("src/embed/clip.rs", &[]),
            f("src/embed/jina.rs", &[]),
            f("src/random_widget.rs", &[]),
        ];
        let caps = classify_capabilities(&files);
        let names: Vec<&str> = caps.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"authentication"));
        assert!(names.contains(&"embedding"));
        assert!(names.contains(&"misc"));
        assert_eq!(
            caps.iter()
                .find(|c| c.name == "embedding")
                .unwrap()
                .files
                .len(),
            2
        );
    }

    #[test]
    fn module_root_files_name_their_parent_and_impact_reaches_transitively() {
        assert_eq!(module_of("src/embed/mod.rs"), "embed");
        assert_eq!(module_of("src/embed/clip.rs"), "clip");
        assert_eq!(module_of("pkg/embed/__init__.py"), "embed");
        assert_eq!(module_of("src/core.rs"), "core");

        let files = vec![
            f(
                "src/core.rs",
                &["use crate::trie::Trie;", "use crate::embed::X;"],
            ),
            f("src/trie.rs", &[]),
            f("src/embed.rs", &["use crate::trie::Trie;"]),
            f("src/api.rs", &["use crate::core::PhysisCore;"]),
        ];
        let edges = dependency_edges(&files);
        assert!(edges.contains(&("core".into(), "trie".into())));
        assert!(edges.contains(&("embed".into(), "trie".into())));
        assert!(edges.contains(&("api".into(), "core".into())));
        // changing `trie` breaks embed, core, and (transitively) api.
        assert_eq!(
            impact_of(&edges, "trie"),
            vec!["api".to_string(), "core".to_string(), "embed".to_string()]
        );
    }
}
