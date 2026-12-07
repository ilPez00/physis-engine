//! The corpus: load, validate, index and traverse the primitive graph.
//!
//! Canonical artifacts are the `.prim` files (already observed by
//! `physis observe` as ordinary `file:` entities). This module is the derived
//! projection over them — same relationship `Bm25Projection` has to a snapshot.
//!
//! Integrity is enforced, not assumed: duplicate ids, unresolved `related` /
//! `compose` edges and missing required fields are load errors, because a
//! corpus with a dangling concept edge would silently degrade every answer
//! composed from it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use physis_kernel::stable_id;
use walkdir::WalkDir;

use crate::format::ParseError;
use crate::primitive::{Depth, Primitive};

/// Override the corpus directory (tests, alternate corpora).
pub const CORPUS_DIR_ENV: &str = "PHYSIS_CORPUS_DIR";
/// Default corpus location relative to the tree root.
pub const DEFAULT_CORPUS_DIR: &str = "corpus";

/// Corpus shape: cheap numbers for `:interview` status lines and the HUD.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CorpusStats {
    pub primitives: usize,
    pub recipes: usize,
    pub quiz_items: usize,
    pub kinds: Vec<(String, usize)>,
    /// Combined tokens at the default depth (the payload actually retrieved).
    pub default_tokens: usize,
    /// Combined tokens at deep depth — the thing we refuse to inject.
    pub deep_tokens: usize,
}

/// One node of the traversal the HUD walks (`Deployment ├── ReplicaSet …`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphNode {
    pub id: String,
    pub kind: String,
    pub title: String,
    /// `(predicate, other-id)` where predicate is `related`, `composes` or
    /// `in-recipe`.
    pub edges: Vec<(String, String)>,
    pub distance: usize,
}

/// The loaded corpus. Canonical `.prim` files in, derived projection out.
#[derive(Debug, Clone)]
pub struct Corpus {
    primitives: Vec<Primitive>,
    by_id: BTreeMap<String, usize>,
    dir: PathBuf,
    fingerprint: String,
}

impl Corpus {
    /// Load every `*.prim` under `dir`. Deterministic order (sorted paths).
    pub fn load(dir: &Path) -> Result<Self> {
        let mut files: Vec<PathBuf> = Vec::new();
        for entry in WalkDir::new(dir).follow_links(false) {
            let entry = entry.map_err(|e| anyhow!("corpus walk failed: {e}"))?;
            if !entry.file_type().is_file() {
                continue;
            }
            if entry.path().extension().and_then(|e| e.to_str()) == Some(crate::PRIM_EXT) {
                files.push(entry.path().to_path_buf());
            }
        }
        files.sort();

        let mut primitives: Vec<Primitive> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        for path in &files {
            let rel = path
                .strip_prefix(dir)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            let text = std::fs::read_to_string(path)
                .map_err(|e| anyhow!("cannot read {}: {e}", path.display()))?;
            match Primitive::parse(&rel, &text) {
                Ok(p) => primitives.push(p),
                Err(ParseError { line, message }) => {
                    errors.push(format!("{}:{line}: {message}", path.display()));
                }
            }
        }
        if !errors.is_empty() {
            errors.sort();
            return Err(anyhow!("corpus parse errors:\n{}", errors.join("\n")));
        }

        let mut by_id: BTreeMap<String, usize> = BTreeMap::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for (i, p) in primitives.iter().enumerate() {
            if !seen.insert(p.id.clone()) {
                errors.push(format!("duplicate id `{}`", p.id));
            }
            by_id.insert(p.id.clone(), i);
        }
        let corpus = Self {
            primitives,
            by_id,
            dir: dir.to_path_buf(),
            fingerprint: String::new(),
        };
        errors.extend(corpus.validate());
        if !errors.is_empty() {
            errors.sort();
            errors.dedup();
            return Err(anyhow!("corpus integrity errors:\n{}", errors.join("\n")));
        }
        Ok(corpus.with_fingerprint())
    }

    /// Load from a tree root, honouring [`CORPUS_DIR_ENV`].
    pub fn load_for_tree(root: &Path) -> Result<Self> {
        Self::load(&corpus_dir(root))
    }

    fn with_fingerprint(mut self) -> Self {
        self.fingerprint = self.compute_fingerprint();
        self
    }

    fn compute_fingerprint(&self) -> String {
        let pairs: Vec<String> = self
            .primitives
            .iter()
            .map(|p| format!("{}={}", p.id, p.content_hash()))
            .collect();
        stable_id(&["physis-interview-corpus", &pairs.join(";")])
    }

    /// Content address of the whole corpus. Any edit to any primitive moves
    /// it, which is exactly what makes the retrieval cache dependency-safe.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn all(&self) -> &[Primitive] {
        &self.primitives
    }

    pub fn len(&self) -> usize {
        self.primitives.len()
    }

    pub fn is_empty(&self) -> bool {
        self.primitives.is_empty()
    }

    pub fn by_id(&self, id: &str) -> Option<&Primitive> {
        self.by_id.get(id).map(|i| &self.primitives[*i])
    }

    /// Retrievable primitives (excludes recipes and quiz items).
    pub fn primitives(&self) -> impl Iterator<Item = &Primitive> {
        self.primitives.iter().filter(|p| p.is_primitive())
    }

    pub fn of_kind<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a Primitive> + 'a {
        self.primitives.iter().filter(move |p| p.kind == kind)
    }

    pub fn recipes(&self) -> impl Iterator<Item = &Primitive> {
        self.primitives.iter().filter(|p| p.is_recipe())
    }

    pub fn quiz_items(&self) -> impl Iterator<Item = &Primitive> {
        self.primitives.iter().filter(|p| p.is_quiz())
    }

    pub fn kinds(&self) -> Vec<String> {
        let mut kinds: BTreeSet<&str> = BTreeSet::new();
        for p in &self.primitives {
            kinds.insert(p.kind.as_str());
        }
        kinds.into_iter().map(str::to_string).collect()
    }

    pub fn stats(&self) -> CorpusStats {
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        for p in &self.primitives {
            *kinds.entry(p.kind.clone()).or_insert(0) += 1;
        }
        CorpusStats {
            primitives: self.primitives().count(),
            recipes: self.recipes().count(),
            quiz_items: self.quiz_items().count(),
            kinds: kinds.into_iter().collect(),
            default_tokens: self
                .primitives()
                .map(|p| p.tokens(crate::DEFAULT_DEPTH))
                .sum(),
            deep_tokens: self.primitives().map(|p| p.tokens(Depth::Deep)).sum(),
        }
    }

    /// Structural invariants. Returns human-readable problems (empty = sound).
    /// `load` refuses a corpus that fails this: a dangling concept edge would
    /// silently degrade every answer composed from it.
    pub fn validate(&self) -> Vec<String> {
        let mut problems: Vec<String> = Vec::new();
        let ids: BTreeSet<&str> = self.primitives.iter().map(|p| p.id.as_str()).collect();
        for p in &self.primitives {
            if p.title.is_empty() {
                problems.push(format!("{}: missing `title`", p.id));
            }
            if !p.is_quiz() && p.invariant().is_empty() {
                problems.push(format!("{}: missing `invariant`", p.id));
            }
            if p.is_primitive() && p.answer_30s().is_empty() {
                problems.push(format!("{}: missing `answer_30s`", p.id));
            }
            for target in p.related().iter().chain(p.compose().iter().map(|c| &c.cmd)) {
                if !ids.contains(target.as_str()) {
                    problems.push(format!("{}: unresolved edge target `{target}`", p.id));
                }
            }
            if p.is_recipe() && p.compose().is_empty() {
                problems.push(format!("{}: recipe with no `compose`", p.id));
            }
            if p.is_quiz() && (p.text("track").is_none() || p.text("question").is_none()) {
                problems.push(format!("{}: quiz item needs `track` and `question`", p.id));
            }
            if p.is_quiz() && p.multi("expects").is_empty() {
                problems.push(format!(
                    "{}: quiz item needs `expects` (nothing to grade)",
                    p.id
                ));
            }
            for m in p.misuse() {
                if m.intent.is_empty() {
                    problems.push(format!(
                        "{}: misuse `{}` needs a reason after `=>`",
                        p.id, m.cmd
                    ));
                }
            }
        }
        problems
    }

    /// Neighbours of one primitive in the concept graph, breadth-first.
    ///
    /// Three edge kinds, all derived from the corpus (no second graph store):
    /// - `related` — undirected concept link, traversed both ways;
    /// - `composes` — recipe → primitive (why the recipe needs it);
    /// - `in-recipe` — primitive → recipe that composes it.
    pub fn graph(&self, id: &str, depth: usize) -> Vec<GraphNode> {
        let mut out: Vec<GraphNode> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let Some(root) = self.by_id(id) else {
            return out;
        };
        seen.insert(root.id.clone());
        out.push(GraphNode {
            id: root.id.clone(),
            kind: root.kind.clone(),
            title: root.title.clone(),
            edges: self.edges_of(root),
            distance: 0,
        });
        let mut frontier: Vec<String> = vec![root.id.clone()];
        for d in 1..=depth {
            let mut next: Vec<String> = Vec::new();
            for from in &frontier {
                for (_, to) in self.edges_of(self.by_id(from).expect("frontier ids exist")) {
                    if !seen.insert(to.clone()) {
                        continue;
                    }
                    if let Some(node) = self.by_id(&to) {
                        out.push(GraphNode {
                            id: node.id.clone(),
                            kind: node.kind.clone(),
                            title: node.title.clone(),
                            edges: self.edges_of(node),
                            distance: d,
                        });
                        next.push(node.id.clone());
                    }
                }
            }
            frontier = next;
        }
        out
    }

    /// Outgoing edges of one primitive: `(predicate, target)`.
    pub fn edges_of(&self, p: &Primitive) -> Vec<(String, String)> {
        let mut edges: Vec<(String, String)> = Vec::new();
        for r in p.related() {
            edges.push(("related".to_string(), r));
        }
        for c in p.compose() {
            edges.push(("composes".to_string(), c.cmd));
        }
        for other in &self.primitives {
            if other.is_recipe() && other.compose().iter().any(|c| c.cmd == p.id) {
                edges.push(("in-recipe".to_string(), other.id.clone()));
            }
            if other.id != p.id && other.related().iter().any(|r| r == &p.id) {
                let already = edges
                    .iter()
                    .any(|(pred, t)| pred == "related" && t == &other.id);
                if !already {
                    edges.push(("related".to_string(), other.id.clone()));
                }
            }
        }
        edges.sort();
        edges.dedup();
        edges
    }

    /// ASCII tree of a concept neighbourhood — the navigation surface the HUD
    /// prints and the spec's `Deployment ├── ReplicaSet …` shape.
    pub fn render_tree(&self, id: &str, depth: usize) -> String {
        let nodes = self.graph(id, depth);
        if nodes.is_empty() {
            return format!("unknown primitive `{id}`");
        }
        let mut out = String::new();
        for n in &nodes {
            let indent = "  ".repeat(n.distance);
            if n.distance == 0 {
                out.push_str(&format!("{} {} · {}\n", n.id, n.title, n.kind));
            } else {
                out.push_str(&format!("{indent}├── {}\n", n.id));
            }
        }
        out
    }
}

/// Resolve the corpus directory for a tree root (env override wins).
pub fn corpus_dir(root: &Path) -> PathBuf {
    corpus_dir_with(root, &physis_config::env::system())
}

/// As [`corpus_dir`], with the override supplied by the caller.
///
/// Resolution order, first hit wins: the `PHYSIS_CORPUS_DIR` override, the
/// tree's own `corpus/`, then a copy shipped beside the executable.
///
/// The third candidate is what makes `physis quiz kubernetes` answer in a
/// directory that was never a Physis checkout. The corpus is 157 `.prim` data
/// files and no code, so there is no reason to require the user to be sitting
/// in this repository for the library to be reachable; the fallback is scoped
/// to "does that directory exist", so a real `corpus/` in the tree always wins
/// and this can never shadow it.
pub fn corpus_dir_with(root: &Path, env: &dyn physis_config::env::Env) -> PathBuf {
    if let Some(dir) = env.get(CORPUS_DIR_ENV) {
        return PathBuf::from(dir);
    }
    let local = root.join(DEFAULT_CORPUS_DIR);
    if local.is_dir() {
        return local;
    }
    shipped_corpus_dir().unwrap_or(local)
}

/// Corpus directories that may ship next to the installed executable.
///
/// Checked relative to the running binary so the answer is correct whether
/// Physis runs from an unpacked tarball or from `~/.local/bin`. Ordered from
/// the standard FHS-ish location to the tarball layout, then the staged
/// public-repo layout (`bin/` beside a sibling `corpus/`).
fn shipped_corpus_candidates(bin: &Path) -> [PathBuf; 4] {
    [
        bin.join("../share/physis").join(DEFAULT_CORPUS_DIR),
        bin.join("../lib/physis").join(DEFAULT_CORPUS_DIR),
        bin.join(DEFAULT_CORPUS_DIR),
        bin.join("..").join(DEFAULT_CORPUS_DIR),
    ]
}

fn shipped_corpus_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bin = exe.parent()?;
    shipped_corpus_candidates(bin)
        .into_iter()
        .find(|c| c.is_dir())
}

#[cfg(test)]
pub(crate) mod test_support {
    /// Write a throwaway corpus for hermetic tests. Returns the temp dir guard
    /// so the caller keeps it alive.
    pub fn temp_corpus(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        for (rel, body) in files {
            let path = dir.path().join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, body).unwrap();
        }
        dir
    }

    pub fn empty_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::temp_corpus;
    use super::*;

    const A: &str = "\
id: k8s.deployment
kind: kubernetes
title: Deployment
invariant: Replica count is declared; the controller converges pods to it.
answer_30s: Declare replicas and let the Deployment controller own the ReplicaSets.
related:
  - k8s.readiness-probe
";
    const B: &str = "\
id: k8s.readiness-probe
kind: kubernetes
title: Readiness probe
invariant: A pod receives Service traffic only while its readiness probe passes.
answer_30s: Gate traffic on a probe that fails when the process cannot serve.
";
    const R: &str = "\
id: recipe.stateless-http-service
kind: recipe
title: Stateless HTTP service
question: how do you run a stateless HTTP service on Kubernetes?
invariant: Every replica is interchangeable; capacity is the only variable.
compose:
  - k8s.deployment => replicas converge and roll without downtime
  - k8s.readiness-probe => broken pods leave the endpoint list
";

    fn corpus() -> (tempfile::TempDir, Corpus) {
        let dir = temp_corpus(&[
            ("k8s/deployment.prim", A),
            ("k8s/readiness.prim", B),
            ("recipes/http.prim", R),
        ]);
        let c = Corpus::load(dir.path()).expect("corpus loads");
        (dir, c)
    }

    #[test]
    fn loads_and_classifies_kinds() {
        let (_d, c) = corpus();
        assert_eq!(c.len(), 3);
        let s = c.stats();
        assert_eq!(s.primitives, 2);
        assert_eq!(s.recipes, 1);
        assert_eq!(s.quiz_items, 0);
        assert!(s.default_tokens < s.deep_tokens.max(s.default_tokens));
        assert_eq!(c.kinds(), ["kubernetes", "recipe"]);
        assert!(c.by_id("k8s.deployment").unwrap().is_primitive());
        assert!(c
            .by_id("recipe.stateless-http-service")
            .unwrap()
            .is_recipe());
    }

    #[test]
    fn fingerprint_is_stable_and_moves_on_content_change() {
        let (dir, c) = corpus();
        let fp = c.fingerprint().to_string();
        assert_eq!(
            Corpus::load(dir.path()).unwrap().fingerprint(),
            fp,
            "stable across loads"
        );
        std::fs::write(
            dir.path().join("k8s/readiness.prim"),
            format!("{B}tags: readiness\n"),
        )
        .unwrap();
        assert_ne!(Corpus::load(dir.path()).unwrap().fingerprint(), fp);
    }

    #[test]
    fn graph_traverses_related_compose_and_in_recipe_edges() {
        let (_d, c) = corpus();
        let nodes = c.graph("k8s.deployment", 2);
        assert_eq!(nodes[0].id, "k8s.deployment");
        let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        assert!(
            ids.contains(&"k8s.readiness-probe"),
            "related is undirected: {ids:?}"
        );
        assert!(
            ids.contains(&"recipe.stateless-http-service"),
            "in-recipe edge: {ids:?}"
        );
        let tree = c.render_tree("k8s.deployment", 1);
        assert!(tree.contains("k8s.readiness-probe"));
        assert!(tree.contains("k8s.deployment Deployment · kubernetes"));
        assert_eq!(c.render_tree("nope", 1), "unknown primitive `nope`");
    }

    #[test]
    fn unresolved_edge_is_a_load_error_not_a_warning() {
        let bad = A.replace("k8s.readiness-probe", "k8s.readiness-probe-typo");
        let dir = temp_corpus(&[("k8s/deployment.prim", &bad)]);
        let err = Corpus::load(dir.path()).unwrap_err().to_string();
        assert!(
            err.contains("unresolved edge target `k8s.readiness-probe-typo`"),
            "{err}"
        );
    }

    #[test]
    fn duplicate_id_is_a_load_error() {
        let dir = temp_corpus(&[("a.prim", A), ("nested/b.prim", A)]);
        let err = Corpus::load(dir.path()).unwrap_err().to_string();
        assert!(err.contains("duplicate id `k8s.deployment`"), "{err}");
    }

    #[test]
    fn missing_invariant_or_short_answer_is_rejected() {
        let dir = temp_corpus(&[("x.prim", "id: x.y\nkind: rust\ntitle: X\n")]);
        let err = Corpus::load(dir.path()).unwrap_err().to_string();
        assert!(err.contains("missing `invariant`"), "{err}");
        assert!(err.contains("missing `answer_30s`"), "{err}");
    }

    #[test]
    fn empty_corpus_loads_but_is_empty() {
        let dir = super::test_support::empty_dir();
        let c = Corpus::load(dir.path()).unwrap();
        assert!(c.is_empty());
        assert_eq!(c.stats().default_tokens, 0);
    }

    #[test]
    fn load_for_tree_finds_the_default_directory() {
        let dir = temp_corpus(&[
            ("corpus/k8s/deployment.prim", A),
            ("corpus/k8s/readiness.prim", B),
        ]);
        // The env override is not involved here; DEFAULT_CORPUS_DIR is.
        let c = Corpus::load_for_tree(dir.path()).unwrap();
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn an_explicit_override_beats_a_shipped_corpus() {
        use physis_config::env::MapEnv;
        let explicit = temp_corpus(&[("x.prim", A)]);
        let env = MapEnv::new().with(CORPUS_DIR_ENV, explicit.path().to_str().unwrap());
        let root = temp_corpus(&[]);
        assert_eq!(corpus_dir_with(root.path(), &env), explicit.path());
    }

    #[test]
    fn a_corpus_in_the_tree_beats_the_shipped_fallback() {
        use physis_config::env::MapEnv;
        // The fallback is keyed on "does that directory exist". A real
        // `corpus/` in the tree must always win, or a checkout of Physis
        // itself would answer questions from the installed copy instead of
        // the one it is editing.
        let root = temp_corpus(&[
            ("corpus/k8s/deployment.prim", A),
            ("corpus/k8s/readiness.prim", B),
        ]);
        let resolved = corpus_dir_with(root.path(), &MapEnv::new());
        assert_eq!(resolved, root.path().join(DEFAULT_CORPUS_DIR));
    }

    #[test]
    fn shipped_candidates_cover_the_staged_layout() {
        // `bin/` beside a sibling `corpus/` is the staged public-repo layout;
        // the installed share/ layout must stay first so it can never be
        // shadowed by a stray sibling corpus.
        let bin = Path::new("/opt/physis/bin");
        let candidates = shipped_corpus_candidates(bin);
        assert_eq!(
            candidates[0],
            bin.join("../share/physis").join(DEFAULT_CORPUS_DIR)
        );
        assert!(
            candidates.contains(&bin.join("..").join(DEFAULT_CORPUS_DIR)),
            "staged layout candidate missing: {candidates:?}"
        );
    }

    #[test]
    fn an_absent_corpus_resolves_to_the_trees_own_path() {
        use physis_config::env::MapEnv;
        // No shipped corpus is reachable from a test binary's temp dir, so
        // this asserts the last-resort arm: the returned path is the one the
        // caller will report as missing, and it is a real error rather than a
        // silent empty corpus.
        let root = temp_corpus(&[]);
        let resolved = corpus_dir_with(root.path(), &MapEnv::new());
        assert!(resolved.ends_with(DEFAULT_CORPUS_DIR));
    }
}
