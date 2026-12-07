//! Interview corpus invariants: the properties the library must keep, checked
//! against the *real* committed corpus rather than a fixture.
//!
//! These are the fitness functions that keep the corpus usable as a graph:
//! every edge resolves, no primitive is unreachable, every required
//! architecture exercise exists, the default retrieval payload stays cheap, and
//! the retrieval cache invalidates when content moves.

use std::path::PathBuf;

use physis_interview::{
    answer_arch, answer_q, answer_q_with_cache, cheatsheet, grade, normalize, retrieve,
    to_question, CacheOutcome, ComposeOptions, Corpus, Depth, InterviewCache, InterviewIndex,
};

fn corpus_root() -> PathBuf {
    // tests/invariants/… → workspace root.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn corpus() -> Corpus {
    Corpus::load_for_tree(&corpus_root()).expect("committed corpus loads and validates")
}

/// The 20 architecture exercises the interview set requires.
const REQUIRED_RECIPES: &[&str] = &[
    "recipe.rest-api",
    "recipe.async-job-processing",
    "recipe.webhook-receiver",
    "recipe.distributed-worker-pool",
    "recipe.cache-backed-api",
    "recipe.database-backed-api",
    "recipe.controller",
    "recipe.file-processing-pipeline",
    "recipe.event-ingestion",
    "recipe.high-throughput-telemetry",
    "recipe.zero-downtime-deploy",
    "recipe.stateful-workload",
    "recipe.rate-limited-api",
    "recipe.resilient-dependent-service",
    "recipe.service-discovery",
    "recipe.graceful-shutdown",
    "recipe.redis-backed-service",
    "recipe.service-debugging",
    "recipe.incident-diagnosis",
    "recipe.local-to-kubernetes",
];

#[test]
fn corpus_loads_with_no_integrity_problems() {
    let c = corpus();
    assert!(c.validate().is_empty(), "{:?}", c.validate());
    assert!(
        c.len() >= 100,
        "corpus is meant to be a corpus: {} objects",
        c.len()
    );
    let kinds = c.kinds();
    for kind in ["kubernetes", "rust", "design", "recipe", "quiz"] {
        assert!(
            kinds.contains(&kind.to_string()),
            "missing kind {kind}: {kinds:?}"
        );
    }
}

#[test]
fn every_required_architecture_exercise_exists_and_composes() {
    let c = corpus();
    for id in REQUIRED_RECIPES {
        let r = c
            .by_id(id)
            .unwrap_or_else(|| panic!("missing required recipe: {id}"));
        assert!(r.is_recipe(), "{id} is not a recipe");
        let compose = r.compose();
        assert!(
            compose.len() >= 3,
            "{id} composes only {} primitives",
            compose.len()
        );
        for edge in &compose {
            assert!(
                c.by_id(&edge.cmd).is_some(),
                "{id} composes unknown `{}`",
                edge.cmd
            );
            assert!(
                !edge.intent.is_empty(),
                "{id}: `{}` needs a reason",
                edge.cmd
            );
        }
        assert!(r.block("flow").is_some(), "{id} has no authored flow");
        assert!(!r.properties().is_empty(), "{id} states no properties");
    }
}

#[test]
fn no_primitive_is_unreachable_in_the_concept_graph() {
    let c = corpus();
    let unreachable: Vec<&str> = c
        .primitives()
        .filter(|p| {
            c.edges_of(p).is_empty()
                && !c.all().iter().any(|o| {
                    o.id != p.id
                        && (o.related().iter().any(|r| r == &p.id)
                            || o.compose().iter().any(|e| e.cmd == p.id))
                })
        })
        .map(|p| p.id.as_str())
        .collect();
    assert!(
        unreachable.is_empty(),
        "unreachable primitives: {unreachable:?}"
    );
}

#[test]
fn default_payload_is_cheap_and_deep_material_is_on_demand_only() {
    let c = corpus();
    let stats = c.stats();
    assert!(
        stats.default_tokens * 3 < stats.deep_tokens,
        "default surface should be far cheaper than deep: {} vs {}",
        stats.default_tokens,
        stats.deep_tokens
    );

    let p = c
        .by_id("k8s.deployment.rolling-update")
        .expect("primitive exists");
    let short = p.render(Depth::Short);
    assert!(
        !short.contains("kubectl rollout"),
        "commands leaked into the default payload: {short}"
    );
    assert!(
        !short.contains("https://"),
        "sources leaked into the default payload"
    );
    assert!(p.render(Depth::Deep).contains("kubectl rollout status"));
}

#[test]
fn composed_answers_respect_their_budget_and_cite_primitives() {
    let c = corpus();
    let index = InterviewIndex::build(&c);
    let opts = ComposeOptions::default().budget(400);
    let (ans, text) = answer_q_with_cache(
        &c,
        &index,
        None,
        "how do I deploy a service without downtime?",
        &opts,
    );
    let body: String = text
        .lines()
        .take_while(|l| !l.trim_start().starts_with('['))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        physis_query::budget::count_tokens(&body) <= opts.budget,
        "hard budget breached:\n{body}"
    );
    assert!(
        ans.primitives
            .iter()
            .any(|p| p.id == "k8s.deployment.rolling-update"),
        "{text}"
    );
    assert_eq!(
        ans.corpus_fp,
        c.fingerprint(),
        "answers carry the corpus they came from"
    );
}

#[test]
fn spec_questions_resolve_to_the_expected_primitives() {
    let c = corpus();
    let index = InterviewIndex::build(&c);
    let cases: &[(&str, &str)] = &[
        (
            "how do I deploy a service without downtime?",
            "k8s.deployment.rolling-update",
        ),
        (
            "how do you share mutable state between tokio tasks?",
            "rust.arc",
        ),
        (
            "what happens if you hold a mutex guard across an await?",
            "rust.mutex-across-await",
        ),
        (
            "how do you bound concurrency for 10k items?",
            "rust.bounded-concurrency",
        ),
        (
            "how do you make an operation safe to retry?",
            "design.idempotency",
        ),
        ("why is my pod pending?", "k8s.scheduler"),
        (
            "what happens when producers outrun consumers?",
            "design.backpressure",
        ),
    ];
    for (question, expected) in cases {
        let hits = retrieve(&c, &index, question, 5);
        let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        assert!(
            ids.contains(expected),
            "`{question}` did not retrieve {expected}: {ids:?}"
        );
        assert!(
            hits.iter().all(|h| !h.why.is_empty()),
            "`{question}` returned a hit with no stated reason"
        );
    }
}

#[test]
fn architecture_answers_land_on_the_right_recipe_and_explain_each_piece() {
    let c = corpus();
    let index = InterviewIndex::build(&c);
    let (ans, text) = answer_arch(
        &c,
        &index,
        "design a service receiving 100k events per minute and processing them asynchronously",
        &ComposeOptions::for_arch(),
    );
    assert_eq!(ans.recipe.as_deref(), Some("recipe.async-job-processing"));
    assert!(text.contains("WHY EACH PIECE EXISTS"), "{text}");
    for (id, why) in &ans.steps {
        assert!(
            c.by_id(id).is_some(),
            "step names an unknown primitive: {id}"
        );
        assert!(!why.is_empty(), "step {id} has no reason");
    }
    let recipe = c.by_id("recipe.async-job-processing").unwrap();
    for p in &ans.properties {
        assert!(recipe.properties().contains(p), "invented property `{p}`");
    }
}

#[test]
fn quiz_items_declare_what_they_grade() {
    let c = corpus();
    let items = c.quiz_items().count();
    assert!(items >= 10, "too few quiz items: {items}");
    for q in c.quiz_items() {
        assert!(
            !q.multi("expects").is_empty(),
            "{} declares no concepts",
            q.id
        );
        for m in q.misuse() {
            assert!(
                !m.intent.is_empty(),
                "{} misuse `{}` has no reason",
                q.id,
                m.cmd
            );
        }
        for r in q.related() {
            assert!(c.by_id(&r).is_some(), "{} relates to unknown `{r}`", q.id);
        }
    }
}

#[test]
fn cheatsheet_fits_its_budget_for_every_track() {
    let c = corpus();
    for track in ["rust", "kubernetes", "architecture", "mixed"] {
        let sheet = cheatsheet(&c, track, 900, true);
        let body: String = sheet
            .lines()
            .take_while(|l| !l.trim_start().starts_with('['))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            physis_query::budget::count_tokens(&body) <= 900,
            "cheat sheet for {track} breached its budget"
        );
        assert!(sheet.contains("CHEATSHEET"), "{sheet}");
    }
}

#[test]
fn retrieval_cache_hits_then_invalidates_when_the_corpus_moves() {
    let c = corpus();
    let cache_dir = tempfile::tempdir().expect("tempdir");
    let cache = InterviewCache::open(cache_dir.path());
    let question = "how do I deploy a service without downtime?";
    let nq = normalize(question);

    let index = InterviewIndex::build(&c);
    let hits = retrieve(&c, &index, question, 5);
    let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
    cache
        .store(&c, &nq, &InterviewCache::memo_for(&c, &ids))
        .expect("cache write");
    assert!(
        matches!(cache.lookup(&c, &nq), CacheOutcome::Hit { .. }),
        "an unchanged corpus must hit"
    );

    // A corpus whose content moved must not serve the previous memo.
    let moved = tempfile::tempdir().expect("tempdir");
    for p in c.all() {
        let src = corpus_root().join("corpus").join(&p.source);
        let dst = moved.path().join(&p.source);
        std::fs::create_dir_all(dst.parent().expect("parent")).expect("mkdir");
        if p.id == "k8s.deployment.rolling-update" {
            // The one edit: same primitive, one extra tag.
            let body = std::fs::read_to_string(&src).expect("read source");
            let edited = body.replace(
                "Maintain enough healthy replicas while replacing the old ReplicaSet.",
                "Maintain enough healthy replicas while replacing the old ReplicaSet (edited).",
            );
            assert_ne!(edited, body, "the edit must actually change the primitive");
            std::fs::write(&dst, edited).expect("write");
        } else {
            std::fs::copy(&src, &dst).expect("copy");
        }
    }
    let moved_corpus = Corpus::load(moved.path()).expect("edited corpus loads");
    assert_ne!(moved_corpus.fingerprint(), c.fingerprint());
    assert!(
        !matches!(cache.lookup(&moved_corpus, &nq), CacheOutcome::Hit { .. }),
        "an edited corpus must not serve the previous memo"
    );
}

/// Token-vs-quality bench: default-depth composition (arm A, the 400-token
/// `:q` default) vs injecting the full deep reference of the same retrieval
/// (arm B: every hit rendered at `Depth::Deep` — 2m answers, all commands with
/// intents, examples, failure modes, sources). Each arm's text is graded with
/// the lexical rubric (`expects` coverage), so the comparison is coverage per
/// token, deterministic and model-free.
///
/// Asserts only structural invariants (arm A holds its budget, deep costs
/// more) — never the verdict. The numbers print as `INTERVIEW-TQ` and the
/// verdict lives in HALF_WIRED row 14, where a negative result is allowed to
/// stand.
#[test]
fn interview_token_quality_default_vs_deep() {
    use std::time::Instant;

    let c = corpus();
    let index = InterviewIndex::build(&c);
    let items: Vec<_> = c.quiz_items().collect();
    assert!(items.len() >= 10, "too few graded items: {}", items.len());

    fn body_tokens(text: &str) -> usize {
        let body: String = text
            .lines()
            .take_while(|l| !l.trim_start().starts_with('['))
            .collect::<Vec<_>>()
            .join("\n");
        physis_query::budget::count_tokens(&body)
    }

    let mut cov_a = 0.0f32;
    let mut cov_b = 0.0f32;
    let mut tok_a = 0usize;
    let mut tok_b = 0usize;
    let mut ms_a = 0u128;
    let mut ms_b = 0u128;
    for item in &items {
        let q = to_question(item);
        let t = Instant::now();
        let (_, text_a) = answer_q(&c, &index, &q.question, &ComposeOptions::default());
        ms_a += t.elapsed().as_millis();
        // Arm B: the on-demand deep reference for the same retrieval, joined.
        // No budget — this is the "load everything" arm the design refuses.
        let t = Instant::now();
        let hits = retrieve(&c, &index, &q.question, 5);
        let text_b: String = hits
            .iter()
            .filter_map(|h| c.by_id(&h.id))
            .map(|p| p.render(Depth::Deep))
            .collect::<Vec<_>>()
            .join("\n");
        ms_b += t.elapsed().as_millis();

        let ta = body_tokens(&text_a);
        let tb = physis_query::budget::count_tokens(&text_b);
        assert!(ta <= 400, "arm A breached its budget: {ta}");
        tok_a += ta;
        tok_b += tb;
        cov_a += grade(&c, &q, &text_a).coverage;
        cov_b += grade(&c, &q, &text_b).coverage;
    }
    let n = items.len() as f32;
    eprintln!(
        "INTERVIEW-TQ items={} cov_a={:.2} cov_b={:.2} tok_a={} tok_b={} ms_a={} ms_b={}",
        items.len(),
        cov_a / n,
        cov_b / n,
        tok_a,
        tok_b,
        ms_a,
        ms_b
    );
    assert!(tok_b > tok_a, "deep must cost more than default depth");
}

/// The model paths must be honest and bounded, and they must never be able to
/// widen what a quiz item is graded against. Pure functions only: no provider is
/// contacted (that is what the crate's `PHYSIS_LLM_LIVE` tests are for).
#[cfg(feature = "llm")]
#[test]
fn grading_prompt_and_model_verdicts_are_bounded_and_rubric_locked() {
    use physis_interview::{build_grade_prompt, parse_grade, pick_chat_model, to_question};

    let c = corpus();
    let item = c.quiz_items().next().expect("corpus has quiz items");
    let q = to_question(item);
    let prompt = build_grade_prompt(&q, "a candidate answer");

    for concept in &q.expects {
        assert!(
            prompt.contains(concept.as_str()),
            "prompt lost declared concept {concept}"
        );
    }
    assert!(prompt.contains("a candidate answer"));
    assert!(
        prompt.len() < 4000,
        "prompt must stay bounded: {} chars",
        prompt.len()
    );

    // A model reply that names things the item never declared cannot change the
    // verdict: unknown labels are reported, `missing` is recomputed locally.
    let reply = "{\"strong\":[\"definitely-not-a-declared-concept\",\"arc\"],\"misused\":[\"global mutable state\"],\"notes\":\"n\"}";
    let verdict = parse_grade(reply, &q, "test:model").expect("parses");
    assert!(
        verdict.strong.iter().all(|s| q.expects.contains(s)),
        "{verdict:?}"
    );
    assert!(
        verdict
            .ignored
            .iter()
            .any(|i| i == "definitely-not-a-declared-concept"),
        "out-of-rubric labels must be reported: {verdict:?}"
    );
    assert_eq!(
        verdict.missing.len() + verdict.strong.len(),
        q.expects.len(),
        "every declared concept is either covered or missing"
    );
    assert!(
        verdict.model.contains(':'),
        "the verdict names the provider: {}",
        verdict.model
    );

    // Discovery never picks an embedding model to chat with.
    assert!(pick_chat_model(&["nomic-embed-text:latest".to_string()]).is_none());
}
