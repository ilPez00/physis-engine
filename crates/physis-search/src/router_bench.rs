//! Phase-2 router bench: can cheap features predict when the semantic leg
//! is worth paying for?
//!
//! Arms: cheap (offline exact+BM25+graph), bm25only (no graph, no embedder),
//! sem (cheap + memoized ollama nomic). Routers: always-cheap, always-sem,
//! threshold (split-half tuned), learned logistic (leave-one-out), oracle.
//!
//! `#[ignore]`d: needs live ollama + `--features embed-http`. One budget
//! (600). Hit = target substring in candidate id, ranked by fused order.
//! Run: `cargo test -p physis-search --features embed-http router_verdict
//! -- --ignored --nocapture`.

#[cfg(test)]
#[cfg(feature = "embed-http")]
pub mod router_bench {
    use std::cell::Cell;
    use std::time::Instant;

    use physis_projection::Embed;
    use physis_query::QueryEngine;

    use crate::context::{compile_context_with, CompileConfig, CompiledContext};

    /// (query, target id substring, category). Setup-asserted: every target
    /// must match an entity, else the corpus moved and tasks need updating.
    /// (query, target id substring, category, focus entity id or None).
    /// Setup-asserted: targets must substring-match, focuses must match
    /// exactly, else the corpus moved and TASKS needs updating.
    const TASKS: &[(&str, &str, &str, Option<&str>)] = &[
        // lexical exact lookup
        (
            "Cargo.toml workspace members",
            "Cargo.toml",
            "lexical",
            None,
        ),
        (
            "physis compile context packet",
            "context.rs",
            "lexical",
            Some("file:crates/physis-search/src/context.rs"),
        ),
        (
            "B1 boundary tests MCP budget",
            "context.rs",
            "lexical",
            Some("file:crates/physis-search/src/context.rs"),
        ),
        (
            "participation ratio effective rank",
            "scale.rs",
            "lexical",
            Some("file:crates/physis-projection/src/scale.rs"),
        ),
        // paraphrase (vocabulary gap)
        (
            "RRF fusion semantic leg compile",
            "context.rs",
            "paraphrase",
            Some("file:crates/physis-search/src/context.rs"),
        ),
        (
            "hypothesis propose evidence coherence",
            "hypothesis.rs",
            "paraphrase",
            Some("file:tests/invariants/hypothesis.rs"),
        ),
        (
            "bounded worktree agent task verify",
            "task_workflow.rs",
            "paraphrase",
            Some("file:tests/invariants/task_workflow.rs"),
        ),
        (
            "magic textbox verb palette",
            "textbox.rs",
            "paraphrase",
            Some("file:apps/physis-hud/src/textbox.rs"),
        ),
        (
            "lens cycle trail back",
            "focus.rs",
            "paraphrase",
            Some("file:apps/physis-hud/src/focus.rs"),
        ),
        (
            "lexically disjoint probes self test",
            "embed.rs",
            "paraphrase",
            Some("file:crates/physis-projection/src/embed.rs"),
        ),
        // concept-to-code
        (
            "token economy context lens",
            "lens.rs",
            "concept",
            Some("file:apps/physis-hud/src/lens.rs"),
        ),
        (
            "who watches a directory as it changes",
            "scan.rs",
            "concept",
            Some("file:crates/physis-discover/src/scan.rs"),
        ),
        (
            "minimum description length compression",
            "scale.rs",
            "concept",
            Some("file:crates/physis-projection/src/scale.rs"),
        ),
        (
            "truth maintenance competing hypotheses",
            "hypothesis.rs",
            "concept",
            Some("file:tests/invariants/hypothesis.rs"),
        ),
        // symbol lookup (mechanical-ish: exact symbol strings)
        (
            "resolve_import_crates",
            "scan.rs",
            "symbol",
            Some("file:crates/physis-discover/src/scan.rs"),
        ),
        (
            "compile_context_with",
            "context.rs",
            "symbol",
            Some("file:crates/physis-search/src/context.rs"),
        ),
        (
            "semantic_self_test",
            "embed.rs",
            "symbol",
            Some("file:crates/physis-projection/src/embed.rs"),
        ),
        (
            "owner_crate",
            "scale.rs",
            "symbol",
            Some("file:crates/physis-projection/src/scale.rs"),
        ),
        // dependency lookup
        (
            "cross-crate import resolution",
            "scan.rs",
            "dependency",
            Some("file:crates/physis-discover/src/scan.rs"),
        ),
        (
            "what depends on physis-query",
            "context.rs",
            "dependency",
            Some("file:crates/physis-query/src/engine.rs"),
        ),
        (
            "federation module registry status",
            "registry.rs",
            "dependency",
            Some("file:tests/invariants/registry.rs"),
        ),
        // causal / debugging
        (
            "why does agreement stay below one",
            "scale.rs",
            "debug",
            Some("file:crates/physis-projection/src/scale.rs"),
        ),
        (
            "row permutation null invariant",
            "scale.rs",
            "debug",
            Some("file:crates/physis-projection/src/scale.rs"),
        ),
        // cross-module
        (
            "HUD snapshot agent view",
            "agent",
            "crossmodule",
            Some("file:apps/physis-hud/src/main.rs"),
        ),
        (
            "MCP stdio server tools list",
            "mcp.rs",
            "crossmodule",
            Some("file:apps/physis-cli/src/mcp.rs"),
        ),
        (
            "observation log append-only",
            "physis-store",
            "crossmodule",
            Some("file:crates/physis-store/src/log.rs"),
        ),
        // configuration / runtime
        (
            "ollama embed endpoint timeout",
            "embed.rs",
            "config",
            Some("file:crates/physis-projection/src/embed.rs"),
        ),
        (
            "hard token budget never exceeded",
            "context.rs",
            "config",
            Some("file:crates/physis-search/src/context.rs"),
        ),
        // historical / change questions
        (
            "structural diff affected entities",
            "engine.rs",
            "change",
            Some("file:crates/physis-query/src/engine.rs"),
        ),
        (
            "git history recent observations",
            "history.rs",
            "change",
            Some("file:tests/invariants/history.rs"),
        ),
        // ambiguous generic (expected hard for both)
        (
            "MCP tools call structured content",
            "tools.rs",
            "generic",
            Some("file:crates/physis-mcp/src/tools.rs"),
        ),
        (
            "search",
            "physis-search",
            "generic",
            Some("file:crates/physis-search/src/lib.rs"),
        ),
        (
            "runtime",
            "physis-runtime",
            "generic",
            Some("file:crates/physis-runtime/src/lib.rs"),
        ),
        // adversarial lexical overlap (query terms point at the wrong file)
        (
            "duplicate suppression jaccard",
            "context.rs",
            "adversarial",
            Some("file:crates/physis-search/src/context.rs"),
        ),
        (
            "deterministic random projection seed",
            "embed.rs",
            "adversarial",
            Some("file:crates/physis-projection/src/embed.rs"),
        ),
        (
            "bounded capture timeout delegate",
            "physis-agent",
            "adversarial",
            Some("file:crates/physis-agent/src/lib.rs"),
        ),
    ];

    /// Counting embedder: delegates, counts uncached inner calls.
    struct CountEmbed<'a> {
        inner: &'a dyn Embed,
        calls: Cell<usize>,
    }
    impl Embed for CountEmbed<'_> {
        fn embed(&self, text: &str) -> Vec<f32> {
            self.calls.set(self.calls.get() + 1);
            self.inner.embed(text)
        }
        fn dimension(&self) -> usize {
            self.inner.dimension()
        }
    }

    fn rank_of(cc: &CompiledContext, target: &str) -> Option<usize> {
        cc.candidates
            .iter()
            .find(|c| c.id.contains(target))
            .and_then(|c| c.fused_rank)
    }

    fn jaccard_terms(a: &str, b: &str) -> f32 {
        let terms = |s: &str| -> std::collections::BTreeSet<String> {
            s.to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .filter(|t| !t.is_empty())
                .map(str::to_string)
                .collect()
        };
        let (sa, sb) = (terms(a), terms(b));
        let inter = sa.intersection(&sb).count() as f32;
        let uni = sa.union(&sb).count() as f32;
        if uni == 0.0 {
            0.0
        } else {
            inter / uni
        }
    }

    struct Row {
        category: &'static str,
        cheap_r1: bool,
        cheap_r3: bool,
        cheap_r5: bool,
        cheap_mrr: f32,
        b25_r1: bool,
        b25_r3: bool,
        b25_r5: bool,
        sem_r1: bool,
        sem_r3: bool,
        sem_r5: bool,
        sem_mrr: f32,
        sem_calls: usize,
        sem_ms: u128,
        cheap_ms: u128,
        foc_r3: bool,
        has_focus: bool,
        // cheap-leg routing features
        f_qlen: f32,
        f_overlap: f32,
        f_margin: f32,
        f_cand: f32,
        f_symbolish: f32,
        f_topscore: f32,
    }

    fn hit(r: Option<usize>, k: usize) -> bool {
        r.is_some_and(|x| x < k)
    }

    fn sigmoid(x: f32) -> f32 {
        1.0 / (1.0 + (-x).exp())
    }

    #[test]
    #[ignore]
    fn router_verdict() {
        let url = std::env::var("PHYSIS_OLLAMA_URL").unwrap_or("http://127.0.0.1:11434".into());
        let probe = url
            .strip_prefix("http://")
            .unwrap_or(&url)
            .trim_end_matches('/');
        if std::net::TcpStream::connect(probe).is_err() {
            println!("router_verdict: ollama unreachable; skip");
            return;
        }
        let mut root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        root.pop();
        root.pop();
        let cfg = physis_discover::DiscoverConfig::default();
        let (rt, found) =
            physis_runtime::Runtime::observe(&root, &cfg).expect("observe workspace root");
        let engine = QueryEngine::new(&rt.snap);
        println!(
            "corpus: {} entities ({} files)",
            rt.snap.entities.len(),
            found.files
        );
        let missing: Vec<String> = TASKS
            .iter()
            .enumerate()
            .filter(|(_, (_, target, _, _))| !rt.snap.entities.keys().any(|id| id.contains(target)))
            .map(|(i, (_, target, _, _))| format!("task {i}: target {target:?}"))
            .collect();
        assert!(
            missing.is_empty(),
            "no entity matches — update TASKS:\n{}",
            missing.join("\n")
        );
        let bad_focus: Vec<String> = TASKS
            .iter()
            .enumerate()
            .filter(|(_, (_, _, _, f))| f.is_some_and(|id| !rt.snap.entities.contains_key(id)))
            .map(|(i, (_, _, _, f))| format!("task {i}: focus {f:?}"))
            .collect();
        assert!(
            bad_focus.is_empty(),
            "focus id absent — update TASKS:\n{}",
            bad_focus.join("\n")
        );

        // Production disk cache (A2 DiskMemoEmbedder): shared with the main
        // checkout so fills are reused; content-hash slots, atomic writes.
        let cache_dir =
            std::path::PathBuf::from(std::env::var("ROUTER_CACHE_DIR").unwrap_or_else(|_| {
                physis_store::StorePaths::for_tree(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
                    .root
                    .join("embed-cache")
                    .to_string_lossy()
                    .into_owned()
            }));
        let rp_disk = physis_projection::embed::DiskMemoEmbedder::new(
            Box::new(physis_projection::RandomProjectionEmbedder::new(768)),
            cache_dir.clone(),
            "rp-768",
        );
        let http = physis_projection::embed::http::HttpEmbed {
            endpoint: format!("{}/api/embeddings", url.trim_end_matches('/')),
            model: std::env::var("PHYSIS_EMBED_MODEL").unwrap_or("nomic-embed-text:latest".into()),
            dim: 768,
            flavor: physis_projection::embed::http::Flavor::Ollama,
            timeout: std::time::Duration::from_secs(15),
            auth: None,
        };
        let memo = physis_projection::MemoEmbedder::new(Box::new(http));
        let sem_disk = physis_projection::embed::DiskMemoEmbedder::new(
            Box::new(memo),
            cache_dir,
            "ollama_nomic-embed-text_latest",
        );
        let rp_dyn: &dyn Embed = &rp_disk;
        let sem_dyn: &dyn Embed = &sem_disk;
        let ccfg = CompileConfig {
            budget: 600,
            ..Default::default()
        };
        let b25cfg = CompileConfig {
            budget: 600,
            structural: false,
            ..Default::default()
        };

        let task_cap = std::env::var("ROUTER_TASKS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(TASKS.len());
        let mut rows: Vec<Row> = Vec::new();
        for (i, (q, target, cat, focus)) in TASKS.iter().enumerate().take(task_cap) {
            let t0 = Instant::now();
            let cc_cheap = compile_context_with(&rt.snap, &engine, q, None, &ccfg, Some(rp_dyn));
            let cheap_ms = t0.elapsed().as_millis();
            let counter = CountEmbed {
                inner: sem_dyn,
                calls: Cell::new(0),
            };
            let t1 = Instant::now();
            let cc_sem = compile_context_with(&rt.snap, &engine, q, None, &ccfg, Some(&counter));
            let sem_ms = t1.elapsed().as_millis();
            let cc_b25 = compile_context_with(&rt.snap, &engine, q, None, &b25cfg, None);
            let (br1, br3, br5) = (
                rank_of(&cc_b25, target),
                rank_of(&cc_b25, target),
                rank_of(&cc_b25, target),
            );
            let (cr1, cr3, cr5) = (
                rank_of(&cc_cheap, target),
                rank_of(&cc_cheap, target),
                rank_of(&cc_cheap, target),
            );
            let (sr1, sr3, sr5) = (
                rank_of(&cc_sem, target),
                rank_of(&cc_sem, target),
                rank_of(&cc_sem, target),
            );
            // focus arm: same sem backend, explicit structural anchor.
            // None focus reuses the unfocused run (no extra compile).
            let fr3 = match focus {
                Some(f) => {
                    let cc_foc =
                        compile_context_with(&rt.snap, &engine, q, Some(f), &ccfg, Some(sem_dyn));
                    hit(rank_of(&cc_foc, target), 3)
                }
                None => hit(sr3, 3),
            };
            // cheap-leg features from the fused top of the cheap run
            let top: Vec<&crate::context::ContextCandidate> =
                cc_cheap.candidates.iter().take(5).collect();
            let overlap = top
                .first()
                .map(|c| jaccard_terms(q, &format!("{} {}", c.id, c.label)))
                .unwrap_or(0.0);
            let lex = |c: &crate::context::ContextCandidate| c.score_lexical.unwrap_or(0.0);
            let margin = match (top.first(), top.get(1)) {
                (Some(a), Some(b)) => (lex(a) - lex(b)).max(0.0),
                _ => 0.0,
            };
            let topscore = top.first().and_then(|c| c.fused_score).unwrap_or(0.0);
            let qlen = q.split_whitespace().count() as f32;
            let symbolish = if q.contains('_') || q.contains("::") || q.contains(".rs") {
                1.0
            } else {
                0.0
            };
            rows.push(Row {
                category: cat,
                cheap_r1: hit(cr1, 1),
                cheap_r3: hit(cr3, 3),
                cheap_r5: hit(cr5, 5),
                cheap_mrr: cr1.map(|r| 1.0 / (r as f32 + 1.0)).unwrap_or(0.0),
                b25_r1: hit(br1, 1),
                b25_r3: hit(br3, 3),
                b25_r5: hit(br5, 5),
                sem_r1: hit(sr1, 1),
                sem_r3: hit(sr3, 3),
                sem_r5: hit(sr5, 5),
                sem_mrr: sr1.map(|r| 1.0 / (r as f32 + 1.0)).unwrap_or(0.0),
                foc_r3: fr3,
                has_focus: focus.is_some(),
                sem_calls: counter.calls.get(),
                sem_ms,
                cheap_ms,
                f_qlen: qlen,
                f_overlap: overlap,
                f_margin: margin,
                f_cand: (cc_cheap.stats.candidate_objects as f32).ln_1p(),
                f_symbolish: symbolish,
                f_topscore: topscore,
            });
            println!(
                "task {i}/{} {cat:<12} cheap_r@3={} sem_r@3={} foc_r@3={} sem_calls={} ({q})",
                task_cap,
                hit(cr3, 3),
                hit(sr3, 3),
                fr3,
                counter.calls.get()
            );
        }

        let n = rows.len() as f32;
        let mean = |f: fn(&Row) -> f32| rows.iter().map(f).sum::<f32>() / n;
        let frac = |f: fn(&Row) -> bool| rows.iter().filter(|r| f(r)).count();
        println!("\nARMS (n={})", rows.len());
        println!(
            "cheap: r@1 {}/{} r@3 {}/{} r@5 {}/{} mrr {:.3} ms_med {}",
            frac(|r| r.cheap_r1),
            rows.len(),
            frac(|r| r.cheap_r3),
            rows.len(),
            frac(|r| r.cheap_r5),
            rows.len(),
            mean(|r| r.cheap_mrr),
            median(rows.iter().map(|r| r.cheap_ms).collect()),
        );
        println!(
            "bm25:  r@1 {}/{} r@3 {}/{} r@5 {}/{}",
            frac(|r| r.b25_r1),
            rows.len(),
            frac(|r| r.b25_r3),
            rows.len(),
            frac(|r| r.b25_r5),
            rows.len(),
        );
        println!(
            "sem:   r@1 {}/{} r@3 {}/{} r@5 {}/{} mrr {:.3} ms_med {} calls_med {}",
            frac(|r| r.sem_r1),
            rows.len(),
            frac(|r| r.sem_r3),
            rows.len(),
            frac(|r| r.sem_r5),
            rows.len(),
            mean(|r| r.sem_mrr),
            median(rows.iter().map(|r| r.sem_ms).collect()),
            median(rows.iter().map(|r| r.sem_calls as u128).collect()),
        );
        // oracle upper bound on r@3
        let oracle = rows
            .iter()
            .filter(|r| r.cheap_r3 || r.sem_r3 || r.b25_r3)
            .count();
        let useful: Vec<bool> = rows.iter().map(|r| r.sem_r3 && !r.cheap_r3).collect();
        let n_useful = useful.iter().filter(|u| **u).count();
        let n_hurt = rows.iter().filter(|r| r.cheap_r3 && !r.sem_r3).count();
        println!(
            "oracle r@3 {oracle}/{} | sem-useful {n_useful} sem-hurt {n_hurt}",
            rows.len()
        );
        // focus arm: only tasks with an explicit anchor count
        let focced: Vec<&Row> = rows.iter().filter(|r| r.has_focus).collect();
        let f_sem = focced.iter().filter(|r| r.sem_r3).count();
        let f_foc = focced.iter().filter(|r| r.foc_r3).count();
        let f_gain = focced.iter().filter(|r| r.foc_r3 && !r.sem_r3).count();
        let f_hurt = focced.iter().filter(|r| !r.foc_r3 && r.sem_r3).count();
        println!(
            "focus r@3 {f_foc}/{} (sem {f_sem}) gain {f_gain} hurt {f_hurt}",
            focced.len()
        );

        // per-category split
        let mut cats: Vec<&str> = rows.iter().map(|r| r.category).collect();
        cats.sort();
        cats.dedup();
        for c in cats {
            let sub: Vec<&Row> = rows.iter().filter(|r| r.category == c).collect();
            let br = sub.iter().filter(|r| r.b25_r3).count();
            let cr = sub.iter().filter(|r| r.cheap_r3).count();
            let sr = sub.iter().filter(|r| r.sem_r3).count();
            println!(
                "  {c:<12} n={} bm25_r@3={br} cheap_r@3={cr} sem_r@3={sr}",
                sub.len()
            );
        }

        // threshold router: fire semantic iff margin < t. Tune t on even
        // tasks (max F1 on usefulness), eval on odd.
        let mut best_t = 0.0f32;
        let mut best_f1 = -1.0f32;
        let mut t = 0.0f32;
        while t <= 1.0001 {
            let (mut tp, mut fp, mut f_) = (0, 0, 0);
            for (i, r) in rows.iter().enumerate() {
                if i % 2 != 0 {
                    continue;
                }
                let fire = r.f_margin < t;
                match (fire, useful[i]) {
                    (true, true) => tp += 1,
                    (true, false) => fp += 1,
                    (false, true) => f_ += 1,
                    _ => {}
                }
            }
            let f1 = if tp + fp + f_ == 0 {
                0.0
            } else {
                2.0 * tp as f32 / (2.0 * tp as f32 + fp as f32 + f_ as f32)
            };
            if f1 > best_f1 {
                best_f1 = f1;
                best_t = t;
            }
            t += 0.05;
        }
        let (mut tp, mut fp, mut f_, mut tn) = (0, 0, 0, 0);
        for (i, r) in rows.iter().enumerate() {
            if i % 2 != 1 {
                continue;
            }
            match (r.f_margin < best_t, useful[i]) {
                (true, true) => tp += 1,
                (true, false) => fp += 1,
                (false, true) => f_ += 1,
                (false, false) => tn += 1,
            }
        }
        let acc = (tp + tn) as f32 / (tp + tn + fp + f_) as f32;
        let majority = (0..rows.len())
            .filter(|i| i % 2 == 1)
            .filter(|i| !useful[*i])
            .count() as f32
            / (tp + tn + fp + f_) as f32;
        println!("threshold(margin<{best_t:.2}): TEST tp={tp} fp={fp} miss={f_} tn={tn} acc={acc:.2} majority={majority:.2}");

        // learned router: logistic on 6 features, leave-one-out, fixed
        // init/iters (deterministic). Compare vs majority baseline.
        let feats = |r: &Row| {
            [
                r.f_qlen / 10.0,
                r.f_overlap,
                r.f_margin,
                r.f_cand / 8.0,
                r.f_symbolish,
                r.f_topscore,
            ]
        };
        let mut loo_ok = 0;
        for held in 0..rows.len() {
            let mut w = [0.0f32; 6];
            let mut b = 0.0f32;
            for _ in 0..500 {
                for (i, r) in rows.iter().enumerate() {
                    if i == held {
                        continue;
                    }
                    let f = feats(r);
                    let p = sigmoid(w.iter().zip(f).map(|(a, x)| a * x).sum::<f32>() + b);
                    let e = (if useful[i] { 1.0 } else { 0.0 }) - p;
                    for j in 0..6 {
                        w[j] += 0.5 * e * f[j];
                    }
                    b += 0.5 * e;
                }
            }
            let f = feats(&rows[held]);
            let p = sigmoid(w.iter().zip(f).map(|(a, x)| a * x).sum::<f32>() + b);
            if (p >= 0.5) == useful[held] {
                loo_ok += 1;
            }
        }
        let loo_acc = loo_ok as f32 / rows.len() as f32;
        let maj_all =
            useful.iter().filter(|u| !**u).count().max(n_useful) as f32 / rows.len() as f32;
        println!(
            "learned-logreg LOO acc={loo_acc:.2} ({loo_ok}/{}) majority={maj_all:.2}",
            rows.len()
        );

        // cost-quality frontier: always-cheap / threshold-router /
        // always-sem / oracle on (calls, r@3).
        let thr_r3 = rows
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                let fire = if i % 2 == 0 {
                    r.f_margin < best_t // train half: same rule, reported separately
                } else {
                    r.f_margin < best_t
                };
                (fire && r.sem_r3) || (!fire && r.cheap_r3)
            })
            .count();
        let thr_calls: usize = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.f_margin < best_t)
            .map(|(_, r)| r.sem_calls)
            .sum();
        let sem_calls_total: usize = rows.iter().map(|r| r.sem_calls).sum();
        println!("PARETO (calls_total, r@3): cheap(0,{}) threshold({thr_calls},{thr_r3}) sem({sem_calls_total},{}) oracle(?,{oracle})",
            frac(|r| r.cheap_r3), frac(|r| r.sem_r3));

        assert!(
            rows.iter().any(|r| r.sem_r3 || r.cheap_r3),
            "no arm retrieves anything — corpus or targets broken"
        );
    }

    fn median(mut v: Vec<u128>) -> u128 {
        v.sort();
        v[v.len() / 2]
    }
}
