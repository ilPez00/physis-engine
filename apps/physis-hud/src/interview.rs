//! Interview tab: the primitive corpus as a navigable lens.
//!
//! Integration choice worth stating: primitive ids (`prim:<id>`) are **not**
//! pushed into the world focus. A primitive is a projection address, and
//! injecting it into the canonical focus would create the second graph the
//! architecture forbids. Instead this module owns its own cursor over the
//! corpus graph, so Enter traverses `related` / `composes` / `in-recipe` edges
//! exactly like the graph pane traverses world edges — same interaction, no
//! second canon.
//!
//! Everything here is a client of `physis-interview`: the HUD renders, it does
//! not retrieve, rank, compose or cache on its own.

use std::path::Path;

use physis_interview::{
    answer_arch, answer_q_with_cache, cheatsheet, quiz_ask, render_question, render_result,
    render_reveal, ComposeOptions, Corpus, Depth, InterviewCache, InterviewIndex, QuizQuestion,
    QuizState, DEFAULT_ARCH_BUDGET, DEFAULT_CHEAT_BUDGET, DEFAULT_Q_BUDGET,
};

/// One navigable row in the interview lens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub kind: String,
}

/// Interview lens state. `corpus` is `None` when the tree has no `corpus/`
/// directory, in which case the tab explains itself instead of failing.
pub struct InterviewState {
    corpus: Option<Corpus>,
    index: Option<InterviewIndex>,
    cache: Option<InterviewCache>,
    /// Rendered output for the current verb (question, answer, quiz, tree…).
    pub output: Option<String>,
    pub title: String,
    /// Navigable neighbours of the current node.
    pub nodes: Vec<Node>,
    pub sel: usize,
    /// LLM provider, resolved on demand by `:llm on` and reused for `:q`/
    /// `:quiz` (resolution may probe `/api/tags`, so it is not per keystroke).
    #[cfg(feature = "llm")]
    pub llm: Option<physis_interview::Llm>,
    /// The primitive the pane is currently showing `:explain` resolves to it,
    /// which is the intuitive behaviour after `:prim <id>`.
    pub current: Option<String>,
    pub quiz: QuizState,
    pub question: Option<QuizQuestion>,
    pub status: String,
}

impl Default for InterviewState {
    fn default() -> Self {
        Self {
            corpus: None,
            index: None,
            cache: None,
            output: None,
            title: String::new(),
            nodes: Vec::new(),
            sel: 0,
            #[cfg(feature = "llm")]
            llm: None,
            current: None,
            quiz: QuizState::default(),
            question: None,
            status: "no corpus loaded".to_string(),
        }
    }
}

impl InterviewState {
    /// Load the corpus for a tree. A missing corpus is a normal state (the tab
    /// then reports where it looked), not an error.
    pub fn load(root: &Path) -> Self {
        match Corpus::load_for_tree(root) {
            Ok(corpus) => {
                let index = InterviewIndex::build(&corpus);
                let stats = corpus.stats();
                let mut st = Self {
                    corpus: Some(corpus),
                    index: Some(index),
                    cache: Some(InterviewCache::open_for_tree(root)),
                    status: format!(
                        "{} objects · {} primitives · {} recipes · {} quiz · :q :arch :quiz :prim :related :cheat",
                        stats.primitives + stats.recipes + stats.quiz_items,
                        stats.primitives,
                        stats.recipes,
                        stats.quiz_items
                    ),
                    ..Default::default()
                };
                st.title = "interview corpus".to_string();
                st
            }
            Err(e) => Self {
                status: format!("corpus not loaded: {e}"),
                ..Default::default()
            },
        }
    }

    pub fn ready(&self) -> bool {
        self.corpus.is_some()
    }

    /// Corpus status report (the `:interview` verb and the tab header).
    pub fn report(&self) -> String {
        let Some(corpus) = &self.corpus else {
            return format!(
                "no interview corpus here.\n  looked for {}\n  create it, or set {}",
                physis_interview::corpus_dir(std::path::Path::new(".")).display(),
                physis_interview::CORPUS_DIR_ENV
            );
        };
        let s = corpus.stats();
        let kinds = s
            .kinds
            .iter()
            .map(|(k, n)| format!("{k} {n}"))
            .collect::<Vec<_>>()
            .join(" · ");
        format!(
            "corpus {}\n  objects {} · primitives {} · recipes {} · quiz {}\n  kinds {}\n  default-depth surface {} tokens · deep {} tokens (deep is on demand: :prim <id> --depth deep)\n  fingerprint {}\n  cache {}",
            corpus.dir().display(),
            corpus.len(),
            s.primitives,
            s.recipes,
            s.quiz_items,
            kinds,
            s.default_tokens,
            s.deep_tokens,
            corpus.fingerprint(),
            physis_interview::cache_dir(&self.root_hint()).display(),
        )
    }

    /// Tree root implied by the corpus location (used for the cache dir).
    fn root_hint(&self) -> std::path::PathBuf {
        match self.corpus.as_ref().and_then(|c| c.dir().parent()) {
            Some(p) => p.to_path_buf(),
            None => std::path::PathBuf::from("."),
        }
    }

    /// Dispatch one interview verb. Returns `(status, tab)` where `tab` is the
    /// interview tab for every verb that produced output.
    pub fn dispatch(&mut self, verb: &str, target: Option<&str>) -> (String, usize) {
        const TAB: usize = 18;
        let arg = target.unwrap_or("").trim();
        match verb {
            "q" => {
                if arg.is_empty() {
                    return ("usage: :q <interview question>".to_string(), 1);
                }
                (self.q(arg), TAB)
            }
            "llm" => (self.llm_verb(arg), TAB),
            "arch" => {
                if arg.is_empty() {
                    return ("usage: :arch <architecture problem>".to_string(), 1);
                }
                (self.arch(arg), TAB)
            }
            "quiz" => (self.quiz(arg), TAB),
            "prim" => {
                if arg.is_empty() {
                    return ("usage: :prim <id|text>".to_string(), 1);
                }
                (self.prim(arg), TAB)
            }
            "related" => {
                let id = if arg.is_empty() {
                    self.current_id()
                } else {
                    Some(arg.to_string())
                };
                match id {
                    Some(id) => (self.related(&id, 1), TAB),
                    None => ("usage: :related <primitive id>".to_string(), 1),
                }
            }
            "explain" => (self.explain(), TAB),
            "cheat" => (self.cheat(if arg.is_empty() { "mixed" } else { arg }), TAB),
            "interview" => (self.report(), TAB),
            other => (format!("unknown interview verb `:{other}`"), 1),
        }
    }

    /// Default-depth token cost of the whole corpus (the retrieval surface the
    /// tab reports, as opposed to the deep cost it refuses to load).
    pub fn corpus_tokens(&self) -> usize {
        self.corpus
            .as_ref()
            .map(|c| c.stats().default_tokens)
            .unwrap_or(0)
    }

    /// The id under the cursor, if any.
    pub fn current_id(&self) -> Option<String> {
        self.nodes.get(self.sel).map(|n| n.id.clone())
    }

    fn show(&mut self, title: impl Into<String>, output: String, nodes: Vec<Node>) {
        self.title = title.into();
        self.output = Some(output);
        self.nodes = nodes;
        self.sel = 0;
    }

    /// `:llm on|off|status` — resolve, report or drop the model provider.
    fn llm_verb(&mut self, arg: &str) -> String {
        #[cfg(feature = "llm")]
        {
            match arg {
                "on" => {
                    let provider = physis_interview::Llm::from_env(&self.root_hint());
                    let status = match provider.probe() {
                        Ok(label) => {
                            let s = format!("llm on · {label}");
                            self.llm = Some(provider);
                            s
                        }
                        Err(e) => {
                            self.llm = None;
                            format!("llm unavailable: {e}")
                        }
                    };
                    self.output = Some(format!(
                        "{status}\n  :q <question> adds the semantic retrieval leg
  :quiz grade <answer> fills the declared rubric with the model
  :llm off to disable"
                    ));
                    self.title = "llm · status".to_string();
                    status
                }
                "off" => {
                    self.llm = None;
                    "llm off (lexical + BM25 ranking, lexical grading)".to_string()
                }
                _ => match &self.llm {
                    Some(p) => format!("llm on · {} ({})", p.label(), p.kind.as_str()),
                    None => "llm off — `:llm on` to resolve a provider".to_string(),
                },
            }
        }
        #[cfg(not(feature = "llm"))]
        {
            let _ = arg;
            "llm not built in — rebuild physis-hud with `--features llm`".to_string()
        }
    }

    /// `:q <question>` — the composed interview answer.
    fn q(&mut self, question: &str) -> String {
        let (Some(corpus), Some(index)) = (self.corpus.as_ref(), self.index.as_ref()) else {
            return "no corpus loaded".to_string();
        };
        let opts = ComposeOptions::default().budget(DEFAULT_Q_BUDGET);
        #[cfg(feature = "llm")]
        let (ans, text, llm_note) = match self.llm.as_mut() {
            Some(provider) => {
                let (ans, text, note) = physis_interview::answer_q_with_llm(
                    corpus,
                    index,
                    self.cache.as_ref(),
                    provider,
                    question,
                    &opts,
                );
                (ans, text, note)
            }
            None => {
                let (ans, text) =
                    answer_q_with_cache(corpus, index, self.cache.as_ref(), question, &opts);
                (ans, text, None)
            }
        };
        #[cfg(not(feature = "llm"))]
        let (ans, text, llm_note) = {
            let (ans, text) =
                answer_q_with_cache(corpus, index, self.cache.as_ref(), question, &opts);
            (ans, text, Option::<String>::None)
        };
        let nodes = ans
            .primitives
            .iter()
            .map(|p| Node {
                id: p.id.clone(),
                kind: p.kind.clone(),
            })
            .collect();
        self.current = ans.primitives.first().map(|p| p.id.clone());
        let _ = &llm_note;
        let status = format!(
            "q · cache {} · {} tokens · {} primitives",
            ans.cache.label(),
            ans.tokens,
            ans.primitives.len()
        );
        self.show(format!("q · {question}"), text, nodes);
        status
    }

    /// `:arch <problem>` — the composed architecture answer.
    fn arch(&mut self, problem: &str) -> String {
        let (Some(corpus), Some(index)) = (self.corpus.as_ref(), self.index.as_ref()) else {
            return "no corpus loaded".to_string();
        };
        let opts = ComposeOptions::for_arch().budget(DEFAULT_ARCH_BUDGET);
        let (ans, text) = answer_arch(corpus, index, problem, &opts);
        let nodes = ans
            .steps
            .iter()
            .map(|(id, _)| Node {
                id: id.clone(),
                kind: "step".to_string(),
            })
            .collect();
        self.current = ans.steps.first().map(|(id, _)| id.clone());
        let status = format!(
            "arch · recipe {} · {} tokens{}",
            ans.recipe.as_deref().unwrap_or("none"),
            ans.tokens,
            if ans.note.is_empty() {
                String::new()
            } else {
                format!(" · {}", ans.note)
            }
        );
        self.show(format!("arch · {problem}"), text, nodes);
        status
    }

    /// `:quiz [track|grade <answer>|reveal]`.
    fn quiz(&mut self, arg: &str) -> String {
        let Some(corpus) = self.corpus.as_ref() else {
            return "no corpus loaded".to_string();
        };
        let mut parts = arg.splitn(2, char::is_whitespace);
        let head = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("").trim().to_string();
        match head {
            "grade" => {
                let Some(q) = self.question.clone() else {
                    return "no pending question — run :quiz <track> first".to_string();
                };
                #[cfg(feature = "llm")]
                let result = physis_interview::grade_with(corpus, &q, &rest, self.llm.as_mut());
                #[cfg(not(feature = "llm"))]
                let result = physis_interview::grade(corpus, &q, &rest);
                let nodes = result
                    .review
                    .iter()
                    .map(|id| Node {
                        id: id.clone(),
                        kind: "review".to_string(),
                    })
                    .collect();
                let text = render_result(corpus, &q, &result);
                let status = format!(
                    "quiz · coverage {:.0}% · {} missing · {} to review",
                    result.coverage * 100.0,
                    result.missing.len(),
                    result.review.len()
                );
                self.show(format!("quiz grade · {}", q.id), text, nodes);
                status
            }
            "reveal" => match self.question.clone() {
                Some(q) => {
                    let text = render_reveal(&q);
                    self.show(format!("quiz reveal · {}", q.id), text, Vec::new());
                    "quiz · model answer (deep payload)".to_string()
                }
                None => "no pending question — run :quiz <track> first".to_string(),
            },
            _ => {
                let track = if head.is_empty() { "mixed" } else { head };
                match quiz_ask(corpus, track, self.quiz.next_seed()) {
                    Some(q) => {
                        let text = render_question(&q, &self.quiz);
                        self.quiz.remember(&q.id);
                        let related: Vec<Node> = q
                            .related
                            .iter()
                            .map(|id| Node {
                                id: id.clone(),
                                kind: "related".to_string(),
                            })
                            .collect();
                        self.show(format!("quiz · {} · {}", q.track, q.id), text, related);
                        self.question = Some(q.clone());
                        format!(
                            "quiz {} · `:quiz grade <your answer>` to grade, `:quiz reveal` for the model answer",
                            q.track
                        )
                    }
                    None => format!("no quiz items for track `{track}`"),
                }
            }
        }
    }

    /// `:prim <id|text>` — a primitive at default depth, or lexical hits.
    fn prim(&mut self, arg: &str) -> String {
        let (Some(corpus), Some(index)) = (self.corpus.as_ref(), self.index.as_ref()) else {
            return "no corpus loaded".to_string();
        };
        if let Some(p) = corpus.by_id(arg) {
            let text = p.render(Depth::Short);
            let nodes = self.neighbours(&p.id);
            self.current = Some(p.id.clone());
            let status = format!("prim · {} · {} tokens", p.id, p.tokens(Depth::Short));
            self.show(format!("prim · {}", p.id), text, nodes);
            return status;
        }
        let hits = physis_interview::retrieve(corpus, index, arg, 5);
        if hits.is_empty() {
            self.show(
                format!("prim · {arg}"),
                format!("nothing matches `{arg}`\n"),
                Vec::new(),
            );
            return "prim · no match".to_string();
        }
        let nodes: Vec<Node> = hits
            .iter()
            .map(|h| Node {
                id: h.id.clone(),
                kind: h.why.join(","),
            })
            .collect();
        let text = hits
            .iter()
            .filter_map(|h| corpus.by_id(&h.id).map(|p| p.render(Depth::Short)))
            .collect::<Vec<_>>()
            .join("\n");
        self.show(format!("prim search · {arg}"), text, nodes);
        format!("prim · {} hits for `{arg}`", hits.len())
    }

    /// `:related [id]` — the concept graph around a primitive.
    fn related(&mut self, id: &str, depth: usize) -> String {
        let Some(corpus) = self.corpus.as_ref() else {
            return "no corpus loaded".to_string();
        };
        let text = corpus.render_tree(id, depth);
        let nodes = self.neighbours(id);
        self.current = Some(id.to_string());
        let status = format!("related · {} · {} neighbours", id, nodes.len());
        self.show(format!("related · {id}"), text, nodes);
        status
    }

    /// `:explain` — the deep reference for the node under the cursor. This is
    /// the only path that loads deep material.
    fn explain(&mut self) -> String {
        let Some(id) = self.current.clone().or_else(|| self.current_id()) else {
            return "nothing selected — run :prim or :q first".to_string();
        };
        let Some(corpus) = self.corpus.as_ref() else {
            return "no corpus loaded".to_string();
        };
        let Some(p) = corpus.by_id(&id) else {
            return format!("unknown primitive `{id}`");
        };
        let text = p.render(Depth::Deep);
        let nodes = self.neighbours(&id);
        let status = format!("explain · {id} · {} tokens (deep)", p.tokens(Depth::Deep));
        self.show(format!("explain · {id}"), text, nodes);
        status
    }

    /// `:cheat [track]` — the compact review sheet.
    fn cheat(&mut self, track: &str) -> String {
        let Some(corpus) = self.corpus.as_ref() else {
            return "no corpus loaded".to_string();
        };
        let text = cheatsheet(corpus, track, DEFAULT_CHEAT_BUDGET, true);
        let kinds = physis_interview::kinds_of_track(track);
        let nodes: Vec<Node> = corpus
            .all()
            .iter()
            .filter(|p| kinds.is_empty() || kinds.contains(&p.kind) || p.is_recipe())
            .map(|p| Node {
                id: p.id.clone(),
                kind: p.kind.clone(),
            })
            .collect();
        let status = format!("cheat · {} · {} lines", track, nodes.len());
        self.show(format!("cheat · {track}"), text, nodes);
        status
    }

    /// Neighbours of a primitive, as navigable nodes (Enter traverses them).
    pub fn neighbours(&self, id: &str) -> Vec<Node> {
        let Some(corpus) = self.corpus.as_ref() else {
            return Vec::new();
        };
        let Some(p) = corpus.by_id(id) else {
            return Vec::new();
        };
        corpus
            .edges_of(p)
            .into_iter()
            .filter_map(|(pred, other)| {
                corpus.by_id(&other).map(|_| Node {
                    id: other,
                    kind: pred,
                })
            })
            .collect()
    }

    /// Enter on the interview tab: focus the node under the cursor, replacing
    /// the pane with that primitive and its own neighbours. This traversal is
    /// what makes the corpus navigable rather than linear.
    pub fn select(&mut self, i: usize) -> String {
        let Some(node) = self.nodes.get(i).cloned() else {
            return "nothing selected".to_string();
        };
        let Some(corpus) = self.corpus.as_ref() else {
            return "no corpus loaded".to_string();
        };
        let Some(p) = corpus.by_id(&node.id) else {
            return format!("unknown primitive `{}`", node.id);
        };
        let text = p.render(Depth::Short);
        let neighbours = self.neighbours(&p.id);
        self.current = Some(p.id.clone());
        let status = format!(
            "focused {} ({}) · {} neighbours · Enter to descend, :related for the tree",
            p.id,
            p.kind,
            neighbours.len()
        );
        self.show(format!("focused · {}", p.id), text, neighbours);
        status
    }

    /// Rows for the neighbour pane: `id  kind`.
    pub fn node_rows(&self) -> Vec<String> {
        self.nodes
            .iter()
            .map(|n| format!("{}  {}", n.id, n.kind))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEPLOY: &str = "\
id: k8s.deployment
kind: kubernetes
title: Deployment
aliases: deploy
questions:
  - how do I deploy without downtime?
invariant: Replica count is declared; the controller converges pods to it.
answer_30s: Declare replicas and let the controller own the ReplicaSets.
when_to_use:
  - stateless services
commands:
  - kubectl rollout status deployment/api => is the new ReplicaSet healthy yet?
related:
  - k8s.readiness-probe
";
    const READY: &str = "\
id: k8s.readiness-probe
kind: kubernetes
title: Readiness probe
invariant: A pod receives Service traffic only while its readiness probe passes.
answer_30s: Gate traffic on a probe that fails when the process cannot serve.
";
    const RECIPE: &str = "\
id: recipe.stateless-http-service
kind: recipe
title: Stateless HTTP service
question: how would you design a stateless http service with zero downtime?
aliases: stateless service
properties:
  - zero downtime rollout
invariant: Every replica is interchangeable.
flow: |
  Ingress
     ↓
  Deployment
compose:
  - k8s.deployment => replicas converge and roll without downtime
  - k8s.readiness-probe => broken pods leave the endpoint list
";

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (rel, body) in [
            ("corpus/k8s/deployment.prim", DEPLOY),
            ("corpus/k8s/readiness.prim", READY),
            ("corpus/recipes/http.prim", RECIPE),
        ] {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        dir
    }

    #[test]
    fn loads_the_corpus_and_reports_it() {
        let dir = tree();
        let st = InterviewState::load(dir.path());
        assert!(st.ready());
        assert!(st.corpus_tokens() > 0);
        let report = st.report();
        assert!(report.contains("primitives 2"), "{report}");
        assert!(report.contains("recipes 1"), "{report}");
    }

    #[test]
    fn missing_corpus_is_a_reported_state_not_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut st = InterviewState::load(dir.path());
        assert!(!st.ready());
        assert!(
            st.report().contains("no interview corpus here"),
            "{}",
            st.report()
        );
        let (status, _) = st.dispatch("q", Some("anything"));
        assert!(status.contains("no corpus"), "{status}");
    }

    #[test]
    fn q_verb_produces_output_and_navigable_nodes() {
        let dir = tree();
        let mut st = InterviewState::load(dir.path());
        let (status, tab) = st.dispatch("q", Some("how do I deploy without downtime?"));
        assert_eq!(tab, 18, "verbs switch to the interview tab");
        assert!(status.contains("cache"), "{status}");
        let out = st.output.clone().unwrap_or_default();
        assert!(out.contains("DIRECT ANSWER"), "{out}");
        assert!(st.node_rows().iter().any(|r| r.contains("k8s.deployment")));

        // Enter descends: the selection becomes the pane, its neighbours the nodes.
        let status = st.select(0);
        assert!(status.contains("focused"), "{status}");
        assert!(st.title.starts_with("focused · "));
        assert!(!st.node_rows().is_empty());
    }

    #[test]
    fn arch_uses_a_recipe_and_explains_each_piece() {
        let dir = tree();
        let mut st = InterviewState::load(dir.path());
        let (status, _) = st.dispatch("arch", Some("stateless http service zero downtime"));
        assert!(status.contains("recipe.stateless-http-service"), "{status}");
        let out = st.output.clone().unwrap_or_default();
        assert!(out.contains("WHY EACH PIECE EXISTS"), "{out}");
        assert!(out.contains("↓"), "authored flow is kept: {out}");
    }

    #[test]
    fn quiz_asks_then_grades() {
        let dir = tempfile::tempdir().unwrap();
        let quiz = "\
id: quiz.rust.x
kind: quiz
track: rust
title: X
question: how do you share state?
expects:
  - arc
  - channels
misuse:
  - arc mutex everywhere => hides the ownership boundary
related:
  - k8s.readiness-probe
answer: |
  Prefer channels.
";
        std::fs::create_dir_all(dir.path().join("corpus/quiz")).unwrap();
        std::fs::create_dir_all(dir.path().join("corpus/k8s")).unwrap();
        std::fs::write(dir.path().join("corpus/quiz/x.prim"), quiz).unwrap();
        std::fs::write(dir.path().join("corpus/k8s/readiness.prim"), READY).unwrap();

        let mut st = InterviewState::load(dir.path());
        let (status, _) = st.dispatch("quiz", Some("rust"));
        assert!(status.contains("quiz rust"), "{status}");
        assert!(st.question.is_some());
        let (status, _) = st.dispatch("quiz", Some("grade arc mutex everywhere"));
        assert!(status.contains("coverage"), "{status}");
        let out = st.output.clone().unwrap_or_default();
        assert!(out.contains("MISSING CONCEPTS"), "{out}");
        assert!(out.contains("not a semantic judgement"), "{out}");
        // The review list falls back to the authored related set here.
        assert!(st
            .node_rows()
            .iter()
            .any(|r| r.contains("k8s.readiness-probe")));
    }

    #[test]
    fn prim_and_explain_move_from_cheap_to_deep_on_demand() {
        let dir = tree();
        let mut st = InterviewState::load(dir.path());
        let (short_status, _) = st.dispatch("prim", Some("k8s.deployment"));
        assert!(short_status.contains("tokens"), "{short_status}");
        let short = st.output.clone().unwrap();
        assert!(
            !short.contains("kubectl rollout status"),
            "commands are deep payload"
        );

        let (deep_status, _) = st.dispatch("explain", None);
        assert!(deep_status.contains("deep"), "{deep_status}");
        let deep = st.output.clone().unwrap();
        assert!(
            deep.contains("kubectl rollout status deployment/api"),
            "{deep}"
        );
    }

    #[test]
    fn unknown_verb_is_reported_without_touching_the_pane() {
        let dir = tree();
        let mut st = InterviewState::load(dir.path());
        st.dispatch("prim", Some("k8s.deployment"));
        let before = st.output.clone();
        let (status, tab) = st.dispatch("nonsense", None);
        assert!(status.contains("unknown interview verb"));
        assert_eq!(tab, 1, "a bad verb must not switch tabs");
        assert_eq!(st.output, before);
    }

    #[test]
    fn report_names_the_cache_location_and_root() {
        let dir = tree();
        let st = InterviewState::load(dir.path());
        let report = st.report();
        assert!(report.contains("interview-cache"), "{report}");
        assert!(st.root_hint().exists());
    }
}
