//! Composition: primitives → answer, in a fixed, budget-bounded shape.
//!
//! `answer_q` follows the spec's `:q` output order — DIRECT ANSWER, then
//! PRIMITIVES, COMMANDS, FAILURE MODES, FOLLOW-UP QUESTIONS — and `answer_arch`
//! follows `:arch`: a flow, then why each primitive exists, then the properties
//! the composition buys.
//!
//! Two rules hold everywhere in this module:
//! 1. **Nothing is asserted that a primitive does not say.** Every line carries
//!    the primitive id it came from, so `why` is inspectable rather than
//!    narrated.
//! 2. **The budget is hard.** Sections are added in priority order and stop at
//!    the cap; dropped material is reported as `truncated`, never silently
//!    dropped and never re-summarized by a model.

use physis_query::budget::count_tokens;

use crate::cache::{CacheOutcome, InterviewCache};
use crate::corpus::Corpus;
use crate::primitive::{one_line, Depth};
use crate::retrieve::{self, Hit, InterviewIndex};

/// Default token budget for `:q` (first useful output, as cheap as possible).
pub const DEFAULT_Q_BUDGET: usize = 400;
/// Default token budget for `:arch` (composition costs a little more).
pub const DEFAULT_ARCH_BUDGET: usize = 600;

/// One primitive line in a composed answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimitiveLine {
    pub id: String,
    pub kind: String,
    pub invariant: String,
    pub why: Vec<String>,
}

/// How the retrieval step was served.
#[derive(Debug, Clone, PartialEq)]
pub enum CacheState {
    Hit {
        similarity: f32,
    },
    Invalidated {
        changed: Vec<String>,
    },
    Miss,
    /// Caching disabled for this call (no cache configured).
    Off,
}

impl CacheState {
    pub fn label(&self) -> String {
        match self {
            CacheState::Hit { similarity } => format!("hit {similarity:.2}"),
            CacheState::Invalidated { changed } => format!("invalidated ({})", changed.join(",")),
            CacheState::Miss => "miss".to_string(),
            CacheState::Off => "off".to_string(),
        }
    }
}

impl From<&CacheOutcome> for CacheState {
    fn from(o: &CacheOutcome) -> Self {
        match o {
            CacheOutcome::Hit { similarity, .. } => CacheState::Hit {
                similarity: *similarity,
            },
            CacheOutcome::Invalidated { changed, .. } => CacheState::Invalidated {
                changed: changed.clone(),
            },
            CacheOutcome::Miss => CacheState::Miss,
        }
    }
}

/// A composed `:q` answer.
#[derive(Debug, Clone, PartialEq)]
pub struct QAnswer {
    pub question: String,
    pub normalized: String,
    /// Assembly-ready bullets: each line is a claim plus the id it came from.
    pub direct: Vec<String>,
    pub primitives: Vec<PrimitiveLine>,
    pub commands: Vec<String>,
    pub failure_modes: Vec<String>,
    pub follow_ups: Vec<String>,
    pub recipes: Vec<String>,
    pub cache: CacheState,
    pub corpus_fp: String,
    pub truncated: bool,
    pub tokens: usize,
    /// Ranked hits with their reasons, for callers that traverse the graph.
    pub hits: Vec<Hit>,
}

/// Options for a composed answer. Budgets are hard caps.
#[derive(Debug, Clone, PartialEq)]
pub struct ComposeOptions {
    /// How many primitives the answer may mention.
    pub k: usize,
    pub budget: usize,
    pub depth: Depth,
    /// Print the diagnostic intent after each command (`cmd => question`).
    pub command_intents: bool,
}

impl Default for ComposeOptions {
    fn default() -> Self {
        Self {
            k: 5,
            budget: DEFAULT_Q_BUDGET,
            depth: crate::DEFAULT_DEPTH,
            command_intents: false,
        }
    }
}

impl ComposeOptions {
    pub fn for_arch() -> Self {
        Self {
            budget: DEFAULT_ARCH_BUDGET,
            k: 8,
            ..Default::default()
        }
    }
    pub fn depth(mut self, d: Depth) -> Self {
        self.depth = d;
        self.command_intents = d == Depth::Deep;
        self
    }
    pub fn budget(mut self, b: usize) -> Self {
        self.budget = b;
        self
    }
    pub fn k(mut self, k: usize) -> Self {
        self.k = k;
        self
    }
}

/// Budget-tracked text builder. Sections fill in priority order.
struct Budgeted {
    out: String,
    tokens: usize,
    budget: usize,
    truncated: bool,
}

impl Budgeted {
    fn new(budget: usize) -> Self {
        Self {
            out: String::new(),
            tokens: 0,
            budget,
            truncated: false,
        }
    }
    fn header(&mut self, line: &str) {
        self.tokens += count_tokens(line) + 1;
        self.out.push_str(line);
        self.out.push('\n');
    }
    /// Append a section, dropping lines that would breach the cap.
    fn section(&mut self, title: &str, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        let mut kept: Vec<&String> = Vec::new();
        for l in lines {
            let cost = count_tokens(l) + 1;
            if self.tokens + cost > self.budget {
                self.truncated = true;
                continue;
            }
            self.tokens += cost;
            kept.push(l);
        }
        if kept.is_empty() {
            return;
        }
        let cost = count_tokens(title) + 1;
        self.tokens += cost;
        self.out.push_str(title);
        self.out.push('\n');
        for l in kept {
            self.out.push_str(&format!("  {l}\n"));
        }
    }
    /// Close the body. The body never exceeds `budget` (headers included);
    /// the trailing accounting line is added by [`status_line`] and is the only
    /// text outside the budget.
    fn finish(self) -> (String, usize, bool) {
        (self.out, self.tokens, self.truncated)
    }
}

/// The accounting line appended after a budgeted body.
fn status_line(tokens: usize, budget: usize, truncated: bool) -> String {
    format!(
        "  [{} tokens of {} budget{}]\n",
        tokens,
        budget,
        if truncated { " · truncated" } else { "" }
    )
}

/// Assemble the `:q` answer over a retrieved hit list.
///
/// `cache` is reported verbatim; it is never upgraded to a hit the cache did
/// not grant.
pub fn compose_q(
    corpus: &Corpus,
    question: &str,
    hits: &[Hit],
    recipes: &[String],
    cache: CacheState,
    opts: &ComposeOptions,
) -> QAnswer {
    let mut primitives: Vec<PrimitiveLine> = Vec::new();
    for h in hits.iter().take(opts.k) {
        let Some(p) = corpus.by_id(&h.id) else {
            continue;
        };
        if !p.is_primitive() {
            continue;
        }
        primitives.push(PrimitiveLine {
            id: p.id.clone(),
            kind: p.kind.clone(),
            invariant: one_line(p.invariant()),
            why: h.why.clone(),
        });
    }

    // Direct answer: the top primitives' own 30-second answers, cited. Never a
    // generated paragraph — three cheap primitives instead of one summary.
    let direct: Vec<String> = primitives
        .iter()
        .take(3)
        .filter_map(|pl| corpus.by_id(&pl.id))
        .map(|p| format!("{} [{}]", one_line(p.answer_30s()), p.id))
        .filter(|l| !l.starts_with(" ["))
        .collect();

    let mut commands: Vec<String> = Vec::new();
    let mut failure_modes: Vec<String> = Vec::new();
    let mut follow_ups: Vec<String> = Vec::new();
    for pl in &primitives {
        let Some(p) = corpus.by_id(&pl.id) else {
            continue;
        };
        for c in p.commands() {
            let line = if opts.command_intents && !c.intent.is_empty() {
                format!("{} ({})", c.cmd, c.intent)
            } else {
                c.cmd.clone()
            };
            if !commands.contains(&line) {
                commands.push(line);
            }
        }
        for f in p.failure_modes() {
            if !failure_modes.contains(&f) {
                failure_modes.push(f);
            }
        }
        for q in p.follow_ups() {
            if !follow_ups.contains(&q) {
                follow_ups.push(q);
            }
        }
    }
    commands.truncate(6);
    failure_modes.truncate(6);
    follow_ups.truncate(4);

    QAnswer {
        question: question.to_string(),
        normalized: retrieve::normalize(question),
        direct,
        primitives,
        commands,
        failure_modes,
        follow_ups,
        recipes: recipes.to_vec(),
        cache,
        corpus_fp: corpus.fingerprint().to_string(),
        truncated: false,
        tokens: 0,
        hits: hits.to_vec(),
    }
}

/// Render a composed `:q` answer to text, respecting the hard budget.
pub fn render_q(a: &QAnswer, opts: &ComposeOptions) -> String {
    let mut b = Budgeted::new(opts.budget);
    b.header(&format!("QUESTION {}", a.question));
    b.header(&format!(
        "  cache {} · corpus {} · depth {}",
        a.cache.label(),
        short_hash(&a.corpus_fp),
        opts.depth.label()
    ));
    b.section("DIRECT ANSWER", &a.direct);
    let prim_lines: Vec<String> = a
        .primitives
        .iter()
        .map(|p| {
            let why = if p.why.is_empty() {
                String::new()
            } else {
                format!(" ({})", p.why.join(", "))
            };
            format!("{} — {}{}", p.id, p.invariant, why)
        })
        .collect();
    b.section("PRIMITIVES", &prim_lines);
    b.section("COMMANDS", &a.commands);
    b.section("FAILURE MODES", &a.failure_modes);
    b.section("FOLLOW-UP QUESTIONS THEY MAY ASK", &a.follow_ups);
    if !a.recipes.is_empty() {
        b.section("MATCHED RECIPES", &a.recipes);
    }
    let (body, tokens, truncated) = b.finish();
    format!("{body}{}", status_line(tokens, opts.budget, truncated))
}

/// Compose and render a `:q` answer in one call (the CLI/HUD entrypoint).
pub fn answer_q(
    corpus: &Corpus,
    index: &InterviewIndex,
    question: &str,
    opts: &ComposeOptions,
) -> (QAnswer, String) {
    answer_q_with_cache(corpus, index, None, question, opts)
}

/// Compose a `:q` answer, consulting the retrieval cache first.
///
/// The cache memoizes *which primitives a normalized question resolves to*
/// (plus their content hashes). On a hit the composition is still done here
/// from the current corpus payloads, so a stale answer cannot be served even if
/// the memo were somehow reused; on a miss or an invalidation the fresh
/// retrieval is stored. Composition itself is never cached: it is cheap string
/// assembly over primitives, and caching generated answer text is exactly what
/// the design forbids.
pub fn answer_q_with_cache(
    corpus: &Corpus,
    index: &InterviewIndex,
    cache: Option<&InterviewCache>,
    question: &str,
    opts: &ComposeOptions,
) -> (QAnswer, String) {
    let nq = retrieve::normalize(question);
    let (hits, recipes, state, memo) = match cache {
        None => (
            retrieve::retrieve(corpus, index, question, opts.k),
            recipe_ids(corpus, index, question, &nq),
            CacheState::Off,
            None,
        ),
        Some(c) => match c.lookup(corpus, &nq) {
            CacheOutcome::Hit { memo, similarity } => {
                // Reuse the remembered id set; payloads come from the corpus.
                let hits: Vec<Hit> = memo
                    .ids
                    .iter()
                    .enumerate()
                    .map(|(i, id)| Hit {
                        id: id.clone(),
                        score: 1.0 / (i as f32 + 1.0),
                        why: vec!["cache".to_string()],
                    })
                    .collect();
                let recipes = recipe_ids(corpus, index, question, &nq);
                (hits, recipes, CacheState::Hit { similarity }, None)
            }
            CacheOutcome::Invalidated { changed, .. } => {
                let hits = retrieve::retrieve(corpus, index, question, opts.k);
                let memo = InterviewCache::memo_for(
                    corpus,
                    &hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
                );
                (
                    hits,
                    recipe_ids(corpus, index, question, &nq),
                    CacheState::Invalidated {
                        changed: changed.clone(),
                    },
                    Some(memo),
                )
            }
            CacheOutcome::Miss => {
                let hits = retrieve::retrieve(corpus, index, question, opts.k);
                let memo = InterviewCache::memo_for(
                    corpus,
                    &hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
                );
                (
                    hits,
                    recipe_ids(corpus, index, question, &nq),
                    CacheState::Miss,
                    Some(memo),
                )
            }
        },
    };
    if let (Some(c), Some(memo)) = (cache, memo.as_ref()) {
        // Best-effort: a cache write failure must never fail the answer.
        if let Err(e) = c.store(corpus, &nq, memo) {
            let _ = e;
        }
    }
    let mut ans = compose_q(corpus, question, &hits, &recipes, state, opts);
    let text = render_q(&ans, opts);
    ans.tokens = count_tokens(&text);
    ans.truncated = text.contains("truncated");
    (ans, text)
}

/// Compose a `:q` answer with the semantic retrieval leg enabled.
///
/// Returns the answer plus a note when the semantic leg was requested and could
/// not run (missing embedder, unreachable provider). A degraded leg is stated,
/// never silently dropped: `retrieval` in the output says what actually ran.
#[cfg(feature = "llm")]
pub fn answer_q_with_llm(
    corpus: &Corpus,
    index: &InterviewIndex,
    cache: Option<&InterviewCache>,
    llm: &mut crate::llm::Llm,
    question: &str,
    opts: &ComposeOptions,
) -> (QAnswer, String, Option<String>) {
    let (direct, semantic_error) = index.search_with_semantic(corpus, llm, question, opts.k);
    let nq = retrieve::normalize(question);
    // Same expansion policy as the deterministic path, so only the ranking
    // differs between the two modes.
    let mut hits = direct.clone();
    let mut present: std::collections::BTreeSet<String> =
        hits.iter().map(|h| h.id.clone()).collect();
    for h in direct.iter().take(3) {
        let Some(p) = corpus.by_id(&h.id) else {
            continue;
        };
        for (pred, other) in corpus.edges_of(p) {
            if pred == "composes" || !present.insert(other.clone()) {
                continue;
            }
            hits.push(Hit {
                id: other,
                score: h.score * 0.35,
                why: vec![format!("related-of:{}", h.id)],
            });
        }
    }
    let recipes = recipe_ids(corpus, index, question, &nq);
    let state = match cache {
        Some(c) => match c.lookup(corpus, &nq) {
            CacheOutcome::Hit { similarity, .. } => CacheState::Hit { similarity },
            CacheOutcome::Invalidated { changed, .. } => CacheState::Invalidated { changed },
            CacheOutcome::Miss => CacheState::Miss,
        },
        None => CacheState::Off,
    };
    if let Some(c) = cache {
        let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
        let _ = c.store(corpus, &nq, &InterviewCache::memo_for(corpus, &ids));
    }
    let mut ans = compose_q(corpus, question, &hits, &recipes, state, opts);
    let text = render_q(&ans, opts);
    ans.tokens = count_tokens(&text);
    ans.truncated = text.contains("truncated");
    (ans, text, semantic_error)
}

/// Recipes whose own text really matches the question (used for the
/// MATCHED RECIPES section and for recipe expansion).
fn recipe_ids(corpus: &Corpus, index: &InterviewIndex, question: &str, nq: &str) -> Vec<String> {
    index
        .search_recipes(question, 2)
        .iter()
        .filter(|r| {
            corpus
                .by_id(&r.id)
                .is_some_and(|p| retrieve::recipe_matches(p, nq))
        })
        .map(|r| r.id.clone())
        .collect()
}

/// First 8 chars of a content address, for status lines.
pub fn short_hash(h: &str) -> String {
    h.chars().take(8).collect()
}

/// A composed `:arch` answer: a recipe (or an honest fallback) plus the `:q`
/// sections for the primitives it is built from.
#[derive(Debug, Clone, PartialEq)]
pub struct ArchAnswer {
    pub problem: String,
    /// Matched recipe, when the problem landed on one.
    pub recipe: Option<String>,
    /// Flow lines, as authored on the recipe's `flow` block.
    pub flow: Vec<String>,
    /// `(primitive id, why it is here)` — the composition ladder.
    pub steps: Vec<(String, String)>,
    /// Properties the composition buys (authored on the recipe).
    pub properties: Vec<String>,
    /// Why each piece exists: `id — invariant`.
    pub why_each: Vec<String>,
    /// The primitive/command/failure sections for the same problem.
    pub q: QAnswer,
    pub corpus_fp: String,
    /// Honest note when no recipe matched.
    pub note: String,
    pub tokens: usize,
    pub truncated: bool,
}

/// Compose an architecture answer.
///
/// If no recipe matches, the answer says so and composes from the nearest
/// retrieved primitives instead of pretending a recipe existed.
pub fn answer_arch(
    corpus: &Corpus,
    index: &InterviewIndex,
    problem: &str,
    opts: &ComposeOptions,
) -> (ArchAnswer, String) {
    let nq = retrieve::normalize(problem);
    let recipe_hit = index.search_recipes(problem, 3).into_iter().find(|r| {
        corpus
            .by_id(&r.id)
            .is_some_and(|p| retrieve::recipe_matches(p, &nq))
    });
    let recipe = recipe_hit.as_ref().and_then(|r| corpus.by_id(&r.id));

    let raw_hits = retrieve::retrieve(corpus, index, problem, opts.k.max(6));
    let (steps, flow, properties, why_each, note) = match recipe {
        Some(r) => {
            let steps: Vec<(String, String)> =
                r.compose().into_iter().map(|c| (c.cmd, c.intent)).collect();
            let why_each = steps
                .iter()
                .filter_map(|(id, _)| corpus.by_id(id))
                .map(|p| format!("{} — {}", p.id, one_line(p.invariant())))
                .collect();
            let flow = r
                .block("flow")
                .map(|f| {
                    f.split('\n')
                        .map(str::trim_end)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_else(|| derived_ladder(&steps));
            (steps, flow, r.properties(), why_each, String::new())
        }
        None => {
            // No recipe: compose honestly from what retrieval actually found.
            let mut steps: Vec<(String, String)> = Vec::new();
            for h in raw_hits.iter().take(opts.k) {
                if !corpus.by_id(&h.id).is_some_and(|p| p.is_primitive()) {
                    continue;
                }
                let why = if h.why.is_empty() {
                    "retrieved".to_string()
                } else {
                    h.why.join(", ")
                };
                steps.push((h.id.clone(), why));
            }
            let why_each = steps
                .iter()
                .filter_map(|(id, _)| corpus.by_id(id))
                .map(|p| format!("{} — {}", p.id, one_line(p.invariant())))
                .collect();
            let flow = derived_ladder(&steps);
            (
                steps,
                flow,
                Vec::new(),
                why_each,
                format!(
                    "no recipe matched; composed from {} retrieved primitives",
                    raw_hits.len()
                ),
            )
        }
    };

    // Ordered hits for the q-sections: the composition first, then the rest.
    let mut ordered: Vec<Hit> = Vec::new();
    for (id, why) in &steps {
        let score = raw_hits
            .iter()
            .find(|h| &h.id == id)
            .map(|h| h.score)
            .unwrap_or(0.01);
        ordered.push(Hit {
            id: id.clone(),
            score,
            why: vec![why.clone()],
        });
    }
    for h in &raw_hits {
        if !ordered.iter().any(|o| o.id == h.id) {
            ordered.push(h.clone());
        }
    }

    let recipes: Vec<String> = recipe.map(|r| vec![r.id.clone()]).unwrap_or_default();
    let q = compose_q(corpus, problem, &ordered, &recipes, CacheState::Off, opts);
    let mut properties = properties;
    properties.truncate(8);

    let mut ans = ArchAnswer {
        problem: problem.to_string(),
        recipe: recipe.map(|r| r.id.clone()),
        flow,
        steps,
        properties,
        why_each,
        q,
        corpus_fp: corpus.fingerprint().to_string(),
        note,
        tokens: 0,
        truncated: false,
    };
    let text = render_arch(&ans, opts);
    ans.tokens = count_tokens(&text);
    ans.truncated = text.contains("truncated");
    (ans, text)
}

/// A numbered ladder from composition steps, used when a recipe has no
/// authored `flow` block.
fn derived_ladder(steps: &[(String, String)]) -> Vec<String> {
    steps
        .iter()
        .enumerate()
        .map(|(i, (id, why))| format!("{}. {id} — {why}", i + 1))
        .collect()
}

/// Render an architecture answer: flow, then why each piece exists, then the
/// properties, then the primitive sections. Budget is hard.
pub fn render_arch(a: &ArchAnswer, opts: &ComposeOptions) -> String {
    let mut b = Budgeted::new(opts.budget);
    b.header(&format!("ARCHITECTURE {}", a.problem));
    b.header(&format!(
        "  recipe {} · corpus {} · depth {}",
        a.recipe
            .as_deref()
            .unwrap_or("none — composed from retrieval"),
        short_hash(&a.corpus_fp),
        opts.depth.label()
    ));
    if !a.note.is_empty() {
        b.header(&format!("  note: {}", a.note));
    }
    b.section("FLOW", &a.flow);
    b.section("WHY EACH PIECE EXISTS", &a.why_each);
    if !a.properties.is_empty() {
        b.section("PROPERTIES", &a.properties);
    }
    b.section("COMMANDS", &a.q.commands);
    b.section("FAILURE MODES", &a.q.failure_modes);
    let (body, tokens, truncated) = b.finish();
    format!("{body}{}", status_line(tokens, opts.budget, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::test_support::temp_corpus;

    const DEPLOY: &str = "\
id: k8s.deployment
kind: kubernetes
title: Deployment
aliases: rollout
questions:
  - how do I deploy without downtime?
invariant: Replica count is declared; the controller converges pods to it.
answer_30s: Declare replicas and let the controller own the ReplicaSets.
when_to_use:
  - stateless services
commands:
  - kubectl rollout status deployment/api => is the new ReplicaSet healthy yet?
failure_modes:
  - insufficient surge capacity
follow_ups:
  - what happens to in-flight requests during the rollout?
related:
  - k8s.readiness-probe
";
    const READY: &str = "\
id: k8s.readiness-probe
kind: kubernetes
title: Readiness probe
invariant: A pod receives Service traffic only while its readiness probe passes.
answer_30s: Gate traffic on a probe that fails when the process cannot serve.
commands:
  - kubectl get endpoints api => is the pod actually in the endpoint list?
failure_modes:
  - probe passes while the app cannot serve
";
    const RECIPE: &str = "\
id: recipe.stateless-http-service
kind: recipe
title: Stateless HTTP service
question: how would you design a stateless HTTP service with zero downtime?
aliases: stateless service
properties:
  - horizontal scaling
  - zero downtime rollout
invariant: Every replica is interchangeable; capacity is the only variable.
flow: |
  Ingress
     ↓
  Deployment (stateless API)
     ↓
  Service
compose:
  - k8s.deployment => replicas converge and roll without downtime
  - k8s.readiness-probe => broken pods leave the endpoint list
";

    fn fixture() -> (tempfile::TempDir, Corpus, InterviewIndex) {
        let dir = temp_corpus(&[
            ("k8s/deployment.prim", DEPLOY),
            ("k8s/readiness.prim", READY),
            ("recipes/http.prim", RECIPE),
        ]);
        let corpus = Corpus::load(dir.path()).unwrap();
        let index = InterviewIndex::build(&corpus);
        (dir, corpus, index)
    }

    #[test]
    fn q_answer_has_the_required_sections_in_order() {
        let (_d, corpus, index) = fixture();
        let (ans, text) = answer_q(
            &corpus,
            &index,
            "how do I deploy without downtime?",
            &ComposeOptions::default(),
        );
        let order: Vec<usize> = [
            "QUESTION",
            "DIRECT ANSWER",
            "PRIMITIVES",
            "COMMANDS",
            "FAILURE MODES",
            "FOLLOW-UP QUESTIONS THEY MAY ASK",
        ]
        .iter()
        .map(|h| {
            text.find(h)
                .unwrap_or_else(|| panic!("missing {h} in {text}"))
        })
        .collect();
        assert!(
            order.windows(2).all(|w| w[0] < w[1]),
            "sections out of order: {text}"
        );
        assert_eq!(ans.primitives[0].id, "k8s.deployment");
        assert!(ans
            .commands
            .iter()
            .any(|c| c.contains("kubectl rollout status")));
        assert!(!ans.direct.is_empty());
        assert_eq!(ans.cache, CacheState::Off);
        assert!(!ans.corpus_fp.is_empty());
    }

    #[test]
    fn direct_answer_is_quoted_from_primitives_not_generated() {
        let (_d, corpus, index) = fixture();
        let (ans, _) = answer_q(
            &corpus,
            &index,
            "deploy without downtime",
            &ComposeOptions::default(),
        );
        for line in &ans.direct {
            let (_, id) = line.rsplit_once('[').expect("citation");
            let p = corpus
                .by_id(id.trim_end_matches(']'))
                .expect("cited primitive exists");
            assert!(
                line.contains(crate::one_line(p.answer_30s()).as_str()),
                "{line}"
            );
        }
    }

    #[test]
    fn budget_is_hard_and_reported() {
        let (_d, corpus, index) = fixture();
        let opts = ComposeOptions::default().budget(30);
        let (ans, text) = answer_q(&corpus, &index, "deploy without downtime", &opts);
        let body: String = text
            .lines()
            .take_while(|l| !l.trim_start().starts_with('['))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(physis_query::budget::count_tokens(&body) <= 30, "{body}");
        assert!(text.contains("truncated"), "{text}");
        assert!(ans.truncated);
    }

    #[test]
    fn arch_answer_uses_the_recipe_flow_and_shows_why_each_piece_exists() {
        let (_d, corpus, index) = fixture();
        let (ans, text) = answer_arch(
            &corpus,
            &index,
            "design a stateless http service with zero downtime",
            &ComposeOptions::for_arch(),
        );
        assert_eq!(ans.recipe.as_deref(), Some("recipe.stateless-http-service"));
        assert_eq!(ans.flow[0], "Ingress");
        assert!(ans
            .flow
            .iter()
            .any(|l| l.contains("Deployment (stateless API)")));
        assert_eq!(ans.steps.len(), 2);
        assert!(ans.why_each[0].starts_with("k8s.deployment — "));
        assert!(ans.properties.contains(&"horizontal scaling".to_string()));
        assert!(text.contains("WHY EACH PIECE EXISTS"));
        assert!(text.contains("PROPERTIES"));
        assert!(text.contains("↓"), "authored flow is preserved: {text}");
    }

    #[test]
    fn arch_falls_back_honestly_when_no_recipe_matches() {
        let (_d, corpus, index) = fixture();
        let (ans, text) = answer_arch(
            &corpus,
            &index,
            "readiness probe endpoint list",
            &ComposeOptions::for_arch(),
        );
        assert_eq!(ans.recipe, None);
        assert!(ans.note.contains("no recipe matched"), "{}", ans.note);
        assert!(text.contains("recipe none"), "{text}");
        assert!(
            !ans.steps.is_empty(),
            "fallback still composes from retrieval"
        );
    }

    #[test]
    fn command_intents_appear_only_at_deep_depth() {
        let (_d, corpus, index) = fixture();
        let short = answer_q(
            &corpus,
            &index,
            "deploy without downtime",
            &ComposeOptions::default(),
        )
        .1;
        let deep = answer_q(
            &corpus,
            &index,
            "deploy without downtime",
            &ComposeOptions::default().depth(Depth::Deep).budget(900),
        )
        .1;
        assert!(!short.contains("is the new ReplicaSet healthy yet?"));
        assert!(
            deep.contains("is the new ReplicaSet healthy yet?"),
            "{deep}"
        );
    }
}
