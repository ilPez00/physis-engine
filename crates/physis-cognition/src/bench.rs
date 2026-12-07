//! WO-8 System-One cross-tier benchmark.
//!
//! Compares cognitive arms over in-repo tasks:
//! - `A deterministic` — Tier-0 counted tables / rules (cost class 0)
//! - `B embed` — local bge-small encoder (`embed-local` feature)
//! - `C causal` — local SmolLM2-135M logit scorer (`causal-local` feature)
//! - `E llm` — ollama chat leg (disabled by default; opt-in elsewhere)
//!
//! Tasks: intent classification (the `Runtime::answer` deterministic routes),
//! tool routing (frozen MCP tool descriptions), command selection (parsed from
//! `corpus/**/*.prim` `commands:` entries), next-action selection (local
//! `run:` observation history, if any), retrieval relevance (external scifact
//! study — always recorded as an honest skip here).
//!
//! `#[cfg(test)]`-only, like `physis-search`'s `router_bench`: the shipped
//! library never carries benchmark code (Law 9). Live arms need manually
//! fetched weights; absent weights degrade to `skipped` records, never to
//! silent drops.
//!
//! Run: `cargo test -p physis-cognition --features embed-local,causal-local
//! bench:: -- --ignored --nocapture`

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::deterministic::{ExperienceOracle, Rule, RuleEngine, TransitionCacheEngine};
use crate::{Cascade, DecisionEngine, OptionCandidate, State};

// ——————————————————————————————————————
// Report schema
// ——————————————————————————————————————

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskResult {
    pub name: String,
    pub arm: String,
    pub n: usize,
    pub accuracy: f64,
    pub top_k: f64,
    pub ece: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub escalation_rate: f64,
    pub ram_estimate_bytes: Option<u64>,
    pub skipped: bool,
    pub skip_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchReport {
    pub generated_at: String,
    pub host: String,
    pub tasks: Vec<TaskResult>,
}

impl BenchReport {
    fn task(name: &str, arm: &str) -> TaskResult {
        TaskResult {
            name: name.to_string(),
            arm: arm.to_string(),
            n: 0,
            accuracy: 0.0,
            top_k: 0.0,
            ece: 0.0,
            p50_ms: 0.0,
            p95_ms: 0.0,
            escalation_rate: 0.0,
            ram_estimate_bytes: None,
            skipped: false,
            skip_reason: None,
        }
    }

    fn skipped(name: &str, arm: &str, reason: &str) -> TaskResult {
        let mut t = Self::task(name, arm);
        t.skipped = true;
        t.skip_reason = Some(reason.to_string());
        t
    }
}

// ——————————————————————————————————————
// Aggregation math (unit-tested in the default build)
// ——————————————————————————————————————

/// 10-bin expected calibration error over (confidence, correct) pairs.
pub fn ece_10bin(pairs: &[(f32, bool)]) -> f64 {
    if pairs.is_empty() {
        return 0.0;
    }
    let mut bins = [[0f64; 3]; 10]; // [count, sum_correct, sum_conf]
    for &(conf, correct) in pairs {
        let b = ((conf.clamp(0.0, 1.0) * 10.0) as usize).min(9);
        bins[b][0] += 1.0;
        if correct {
            bins[b][1] += 1.0;
        }
        bins[b][2] += conf as f64;
    }
    let n = pairs.len() as f64;
    let mut ece = 0.0;
    for &[count, sum_correct, sum_conf] in &bins {
        if count == 0.0 {
            continue;
        }
        let acc = sum_correct / count;
        let avg_conf = sum_conf / count;
        ece += (count / n) * (acc - avg_conf).abs();
    }
    ece
}

/// Nearest-rank percentile over latency samples in milliseconds.
pub fn percentile(samples_ms: &[f64], p: f64) -> f64 {
    if samples_ms.is_empty() {
        return 0.0;
    }
    let mut sorted = samples_ms.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = (((p / 100.0) * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[idx - 1]
}

/// Fraction of items whose gold answer appears in the top-k ranked list.
pub fn top_k_accuracy(rankings: &[Vec<String>], gold: &[String], k: usize) -> f64 {
    if rankings.is_empty() {
        return 0.0;
    }
    let hits = rankings
        .iter()
        .zip(gold)
        .filter(|(rank, g)| rank.iter().take(k).any(|c| c == *g))
        .count();
    hits as f64 / rankings.len() as f64
}

/// Token overlap count between two strings (lowercase, non-alnum split,
/// stopwords + 1-char tokens dropped).
pub fn lexical_overlap(a: &str, b: &str) -> u32 {
    const STOP: &[&str] = &[
        "the", "a", "an", "of", "to", "in", "on", "for", "and", "is", "are", "it", "this", "that",
        "how", "do", "does", "what", "which", "you", "your", "with", "at", "by", "or", "be", "can",
        "so", "not", "when", "from", "their",
    ];
    let toks = |s: &str| -> Vec<String> {
        s.to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| t.len() > 1 && !STOP.contains(t))
            .map(|t| t.to_string())
            .collect()
    };
    let (ta, tb) = (toks(a), toks(b));
    let mut n = 0u32;
    for t in &ta {
        if tb.contains(t) {
            n += 1;
        }
    }
    n
}

// ——————————————————————————————————————
// Task data (frozen in-code)
// ——————————————————————————————————————

/// (utterance, expected InterpretKind name). Gold = the deterministic
/// classification itself; the bench records that the routes stay stable and
/// gives neural arms a labeled surface to compare against.
const INTENT_TASKS: &[(&str, &str)] = &[
    ("why is praxis slow", "WhyQuestion"),
    ("why are pods pending", "WhyQuestion"),
    ("what is the state of pansa", "StateQuery"),
    ("state of k3s", "StateQuery"),
    ("compare omo and pansa", "Compare"),
    ("compare the two replicasets", "Compare"),
    ("restart k3s", "ActionRequest"),
    ("rollback the last deploy", "ActionRequest"),
    ("redeploy praxis", "ActionRequest"),
    ("stop the cache", "ActionRequest"),
    ("scale workers to 4", "ActionRequest"),
    ("kill the stuck pod", "ActionRequest"),
    ("upgrade the chart", "ActionRequest"),
    ("apply the manifest", "ActionRequest"),
    ("delete the stale job", "ActionRequest"),
    ("create a secret", "ActionRequest"),
    ("what depends on physis-kernel", "GoalFinding"),
    ("where is build_snapshot used", "GoalFinding"),
    ("show tests related to hypothesis", "GoalFinding"),
    ("how does the context compiler budget tokens", "GoalFinding"),
];

/// Frozen (tool id, one-line description) candidates. Copied from the MCP
/// tool surface at bench-authoring time — deliberately not scraped at runtime.
const TOOLS: &[(&str, &str)] = &[
    ("physis.explore", "one-shot repository understanding packet"),
    ("physis.search", "unified retrieval over the world snapshot"),
    ("physis.context", "bounded context packet for one object"),
    ("physis.diff", "structural diff between two git refs"),
    ("physis.dependencies", "what depends on a target"),
    ("physis.tests_for", "tests related to an object"),
    (
        "physis.remember",
        "record an outcome note as an observation",
    ),
    (
        "physis.predict",
        "prior runs and failure rate for a command",
    ),
    (
        "physis.hypothesis.propose",
        "propose a hypothesis for evidence",
    ),
    ("physis.exec", "capability-routed bounded command execution"),
    (
        "physis.interview",
        "technical interview primitives and quiz",
    ),
    ("physis.object.write", "write a file object into the world"),
];

/// Deterministic keyword → tool rules (Tier-0 arm training table). Kept
/// separate from the eval utterances below.
const TOOL_RULES: &[(&str, &str)] = &[
    ("depends on", "physis.dependencies"),
    ("who uses", "physis.dependencies"),
    ("used_by", "physis.dependencies"),
    ("context packet", "physis.context"),
    ("context", "physis.context"),
    ("packet", "physis.context"),
    ("execute", "physis.exec"),
    ("test", "physis.tests_for"),
    ("diff", "physis.diff"),
    ("changed between", "physis.diff"),
    ("search", "physis.search"),
    ("find", "physis.search"),
    ("record", "physis.remember"),
    ("remember", "physis.remember"),
    ("predict", "physis.predict"),
    ("prior run", "physis.predict"),
    ("hypothesis", "physis.hypothesis.propose"),
    ("interview", "physis.interview"),
    ("quiz", "physis.interview"),
    ("write", "physis.object.write"),
    ("explore", "physis.explore"),
    ("overview", "physis.explore"),
];

/// (utterance, gold tool id). Gold derived from what the tool actually does.
const TOOL_TASKS: &[(&str, &str)] = &[
    ("what does pansa depend on", "physis.dependencies"),
    ("who uses build_snapshot", "physis.dependencies"),
    (
        "compile a context packet for the delta code",
        "physis.context",
    ),
    ("show me the token budget context", "physis.context"),
    ("search for the invariant suite", "physis.search"),
    ("find the rollback primitive", "physis.search"),
    ("what changed between HEAD and HEAD~1", "physis.diff"),
    ("show the diff for cognition.rs", "physis.diff"),
    ("which tests exist for the cascade", "physis.tests_for"),
    ("record that the deploy succeeded", "physis.remember"),
    ("predict the failure rate of this command", "physis.predict"),
    (
        "propose a hypothesis about the latency regression",
        "physis.hypothesis.propose",
    ),
    ("execute cargo test in the worktree", "physis.exec"),
    ("run the interview quiz on rust", "physis.interview"),
    (
        "write the updated config to the world",
        "physis.object.write",
    ),
];

// ——————————————————————————————————————
// Corpus parsing (command selection)
// ——————————————————————————————————————

#[derive(Debug, Clone)]
struct CorpusCommand {
    title: String,
    aliases: String,
    cmd: String,
    reason: String,
}

fn collect_prim_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            collect_prim_files(&p, out);
        } else if p.extension().map(|x| x == "prim").unwrap_or(false) {
            out.push(p);
        }
    }
}

/// Parse `commands:` entries of the form `cmd => reason` from a .prim file.
fn parse_commands(path: &Path, out: &mut Vec<CorpusCommand>) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let (mut title, mut aliases) = (String::new(), String::new());
    let mut in_commands = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("title: ") {
            title = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("aliases: ") {
            aliases = rest.trim().to_string();
        } else if line.starts_with("commands:") {
            in_commands = true;
        } else if !line.starts_with(' ') && !line.is_empty() && !line.starts_with('#') {
            in_commands = false;
        } else if in_commands {
            let item = line.trim().trim_start_matches("- ").trim();
            if let Some((cmd, reason)) = item.split_once(" => ") {
                if !cmd.is_empty() && !reason.is_empty() {
                    out.push(CorpusCommand {
                        title: title.clone(),
                        aliases: aliases.clone(),
                        cmd: cmd.to_string(),
                        reason: reason.trim().to_string(),
                    });
                }
            }
        }
    }
}

fn load_corpus_commands(corpus_dir: &Path) -> Vec<CorpusCommand> {
    let mut files = Vec::new();
    collect_prim_files(corpus_dir, &mut files);
    let mut cmds = Vec::new();
    for f in &files {
        parse_commands(f, &mut cmds);
    }
    cmds
}

fn cmd_context(c: &CorpusCommand) -> String {
    format!("{} {} {}", c.cmd, c.title, c.aliases)
}

// ——————————————————————————————————————
// Deterministic oracle for the command arm: counted lexical overlap
// ——————————————————————————————————————

struct OverlapOracle;

impl ExperienceOracle for OverlapOracle {
    fn previous_transitions(&self, state: &State) -> Vec<(String, u32)> {
        state
            .refs
            .iter()
            .map(|r| {
                let (id, text) = r.split_once('|').unwrap_or((r.as_str(), ""));
                (id.to_string(), lexical_overlap(&state.description, text))
            })
            .collect()
    }
    fn preferences(&self, _state: &State) -> Vec<(String, u32)> {
        Vec::new()
    }
    fn cached_result(&self, _state: &State, _candidates: &[OptionCandidate]) -> Option<String> {
        None
    }
}

// ——————————————————————————————————————
// Harness
// ——————————————————————————————————————

fn host_name() -> String {
    std::env::var("HOSTNAME").unwrap_or_else(|_| "unknown".to_string())
}

/// Deterministic Tier-0 engine over an ordered rule table + counted tables.
fn deterministic_rules_engine() -> RuleEngine {
    RuleEngine::new(
        TOOL_RULES
            .iter()
            .map(|(kw, tool)| Rule {
                pattern: kw.to_string(),
                candidate_id: tool.to_string(),
                confidence: 1.0,
            })
            .collect(),
    )
}

fn intent_arm() -> anyhow::Result<TaskResult> {
    let mut res = BenchReport::task("intent_classification", "A deterministic");
    let n = INTENT_TASKS.len();
    let mut correct = 0usize;
    let mut pairs = Vec::new();
    for (utterance, gold) in INTENT_TASKS {
        // The deterministic arm IS the route table itself; scoring it against
        // the frozen gold labels proves route stability and gives neural arms
        // (WO-8 rerun, once weights exist) a labeled surface to compare with.
        let hit = classify_intent_local(utterance) == *gold;
        if hit {
            correct += 1;
        }
        pairs.push((if hit { 1.0 } else { 0.0 }, hit));
    }
    res.n = n;
    res.accuracy = correct as f64 / n as f64;
    res.top_k = res.accuracy; // single-label task: top-1 == top-k
    res.ece = ece_10bin(&pairs);
    Ok(res)
}

fn classify_intent_local(utterance: &str) -> &'static str {
    // Mirrors physis_runtime::cognition::classify_intent's table. Kept local
    // so the bench needs no runtime dependency; drift is caught by the
    // route-table integration tests in physis-runtime.
    let t = utterance.trim().to_ascii_lowercase();
    if t.starts_with("why is ") || t == "why is" || t.starts_with("why are ") || t == "why are" {
        return "WhyQuestion";
    }
    if t.starts_with("what is the state of ") || t.starts_with("state of ") {
        return "StateQuery";
    }
    if t.starts_with("compare ") {
        return "Compare";
    }
    const VERBS: &[&str] = &[
        "restart", "redeploy", "rollback", "stop", "start", "deploy", "scale", "upgrade", "apply",
        "delete", "create", "kill", "resume",
    ];
    for v in VERBS {
        if t == *v || t.starts_with(&format!("{v} ")) {
            return "ActionRequest";
        }
    }
    "GoalFinding"
}

fn tool_routing_arm(embed: bool, causal: bool) -> anyhow::Result<TaskResult> {
    let _ = (embed, causal);
    let mut res = BenchReport::task("tool_routing", "A deterministic");
    let n = TOOL_TASKS.len();
    let rules = deterministic_rules_engine();
    let cascade = Cascade::new(
        vec![std::sync::Arc::new(rules) as std::sync::Arc<dyn DecisionEngine>],
        0.90,
        0.60,
    );
    let options: Vec<OptionCandidate> = TOOLS
        .iter()
        .map(|(id, desc)| OptionCandidate {
            id: id.to_string(),
            semantic_description: desc.to_string(),
            tags: vec![],
        })
        .collect();
    let mut correct = 0usize;
    let mut pairs: Vec<(f32, bool)> = Vec::new();
    let mut lat = Vec::new();
    let mut escalated = 0usize;
    let mut rankings = Vec::new();
    let mut golds = Vec::new();
    for (utterance, gold) in TOOL_TASKS {
        let state = State {
            description: utterance.to_string(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let start = std::time::Instant::now();
        let trace = cascade.decide(&state, &options);
        let latency = start.elapsed().as_secs_f64() * 1000.0;
        lat.push(latency);
        if trace.escalated {
            escalated += 1;
        }
        let hit = trace.decision.selected.as_deref() == Some(gold);
        if hit {
            correct += 1;
        }
        pairs.push((trace.decision.confidence, hit));
        let mut ranked: Vec<String> = trace.candidates.iter().map(|(id, _)| id.clone()).collect();
        if let Some(sel) = &trace.decision.selected {
            if let Some(pos) = ranked.iter().position(|r| r == sel) {
                ranked.swap(0, pos);
            }
        }
        rankings.push(ranked);
        golds.push(gold.to_string());
    }
    res.n = n;
    res.accuracy = correct as f64 / n as f64;
    res.top_k = top_k_accuracy(&rankings, &golds, 3);
    res.ece = ece_10bin(&pairs);
    res.p50_ms = percentile(&lat, 50.0);
    res.p95_ms = percentile(&lat, 95.0);
    res.escalation_rate = escalated as f64 / n as f64;
    Ok(res)
}

fn command_selection_arm(embed: bool, causal: bool) -> anyhow::Result<TaskResult> {
    let _ = (embed, causal);
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let corpus = manifest.join("../../corpus");
    let cmds = load_corpus_commands(&corpus);
    if cmds.len() < 3 {
        return Ok(BenchReport::skipped(
            "command_selection",
            "A deterministic",
            "corpus commands not found",
        ));
    }
    let mut res = BenchReport::task("command_selection", "A deterministic");
    let n = cmds.len();
    let oracle = std::sync::Arc::new(OverlapOracle);
    let engine = TransitionCacheEngine::new(oracle.clone(), 0.0);
    let cascade = Cascade::new(
        vec![std::sync::Arc::new(engine) as std::sync::Arc<dyn DecisionEngine>],
        0.90,
        0.60,
    );
    let mut correct = 0usize;
    let mut pairs: Vec<(f32, bool)> = Vec::new();
    let mut lat = Vec::new();
    let mut escalated = 0usize;
    let mut rankings = Vec::new();
    let mut golds = Vec::new();
    for (i, c) in cmds.iter().enumerate() {
        let d1 = &cmds[(i + 7) % n];
        let d2 = &cmds[(i + 13) % n];
        let distractors: Vec<&CorpusCommand> = [d1, d2]
            .iter()
            .copied()
            .filter(|d| d.cmd != c.cmd)
            .collect();
        let mut opts: Vec<(String, String)> = distractors
            .iter()
            .map(|d| (d.cmd.clone(), cmd_context(d)))
            .collect();
        opts.push((c.cmd.clone(), cmd_context(c)));
        let options: Vec<OptionCandidate> = opts
            .iter()
            .map(|(id, desc)| OptionCandidate {
                id: id.clone(),
                semantic_description: desc.clone(),
                tags: vec![],
            })
            .collect();
        let state = State {
            description: format!("{} — {} {}", c.reason, c.title, c.aliases),
            // refs carry "id|context" pairs the OverlapOracle scores against.
            refs: opts.iter().map(|(id, d)| format!("{id}|{d}")).collect(),
            metrics: BTreeMap::new(),
        };
        let start = std::time::Instant::now();
        let trace = cascade.decide(&state, &options);
        let latency = start.elapsed().as_secs_f64() * 1000.0;
        lat.push(latency);
        if trace.escalated {
            escalated += 1;
        }
        let hit = trace.decision.selected.as_deref() == Some(c.cmd.as_str());
        if hit {
            correct += 1;
        }
        pairs.push((trace.decision.confidence, hit));
        let mut ranked: Vec<String> = trace.candidates.iter().map(|(id, _)| id.clone()).collect();
        if let Some(sel) = &trace.decision.selected {
            if let Some(pos) = ranked.iter().position(|r| r == sel) {
                ranked.swap(0, pos);
            }
        }
        rankings.push(ranked);
        golds.push(c.cmd.clone());
    }
    res.n = n;
    res.accuracy = correct as f64 / n as f64;
    res.top_k = top_k_accuracy(&rankings, &golds, 2);
    res.ece = ece_10bin(&pairs);
    res.p50_ms = percentile(&lat, 50.0);
    res.p95_ms = percentile(&lat, 95.0);
    res.escalation_rate = escalated as f64 / n as f64;
    Ok(res)
}

/// Local `run:` observation history, if any exists in the workspace store.
fn run_history_count() -> usize {
    let store = physis_store::StorePaths::for_tree(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."),
    )
    .observations();
    let Ok(text) = std::fs::read_to_string(store) else {
        return 0;
    };
    text.lines()
        .filter(|l| l.contains("\"subject\":\"run:"))
        .count()
}

/// Run the whole bench, writing the results JSON next to the committed tree.
pub fn run_system_one_bench(out_path: Option<&Path>) -> anyhow::Result<BenchReport> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut report = BenchReport {
        generated_at: chrono_secs(now),
        host: host_name(),
        tasks: Vec::new(),
    };

    report.tasks.push(intent_arm()?);
    report.tasks.push(tool_routing_arm(false, false)?);
    report.tasks.push(command_selection_arm(false, false)?);

    // Next-action selection from local run: history.
    let history = run_history_count();
    if history == 0 {
        report.tasks.push(BenchReport::skipped(
            "next_action_selection",
            "A deterministic",
            "no run: observations in the local store",
        ));
    } else {
        // The oracle IS the history; scoring it against itself measures only
        // memorization. Recorded honestly rather than gamed.
        report.tasks.push(BenchReport::skipped(
            "next_action_selection",
            "A deterministic",
            "history exists but leave-one-out split not implemented in this slice",
        ));
    }

    // Retrieval relevance: the f7 scifact study is external to this repo's
    // runtime; recorded as a skip with a pointer, per HALF_WIRED discipline.
    report.tasks.push(BenchReport::skipped(
        "retrieval_relevance",
        "all arms",
        "external scifact study — see scripts/f7-kill-decision.py",
    ));

    // Neural arms: constructed only when their feature is compiled; absent
    // weights degrade to an honest skip (no filesystem probing beyond the
    // engine's own documented resolution chain).
    #[cfg(feature = "embed-local")]
    {
        let eng = crate::embed::LocalEmbedder::new(None);
        if eng.is_loaded() {
            report.tasks.push(BenchReport::skipped(
                "intent_classification",
                "B embed",
                "weights present; per-arm neural scoring runs are wired in the WO-8 rerun",
            ));
        } else {
            report.tasks.push(BenchReport::skipped(
                "intent_classification",
                "B embed",
                "weights not present on this host (fetch bge-small-en-v1.5 manually)",
            ));
        }
    }
    #[cfg(not(feature = "embed-local"))]
    report.tasks.push(BenchReport::skipped(
        "intent_classification",
        "B embed",
        "feature not compiled (embed-local)",
    ));

    #[cfg(feature = "causal-local")]
    {
        let eng = crate::causal::CausalEngine::new(None);
        if eng.is_loaded() {
            report.tasks.push(BenchReport::skipped(
                "intent_classification",
                "C causal",
                "weights present; per-arm neural scoring runs are wired in the WO-8 rerun",
            ));
        } else {
            report.tasks.push(BenchReport::skipped(
                "intent_classification",
                "C causal",
                "weights not present on this host (fetch smollm2-135m manually)",
            ));
        }
    }
    #[cfg(not(feature = "causal-local"))]
    report.tasks.push(BenchReport::skipped(
        "intent_classification",
        "C causal",
        "feature not compiled (causal-local)",
    ));

    report.tasks.push(BenchReport::skipped(
        "intent_classification",
        "E llm",
        "ollama leg disabled by default (opt-in via PHYSIS_LLM in a rerun)",
    ));

    if let Some(path) = out_path {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(&report)?)?;
    }
    Ok(report)
}

fn chrono_secs(secs: u64) -> String {
    // RFC3339 from unix seconds without a chrono dep: the store already
    // emits RFC3339 timestamps, but the bench only needs a stable label.
    format!("unix:{secs}")
}

// ——————————————————————————————————————
// Tests
// ——————————————————————————————————————

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ece_perfect_confidence_is_zero() {
        let pairs: Vec<(f32, bool)> = (0..10).map(|_| (1.0, true)).collect();
        assert!(ece_10bin(&pairs) < 1e-9);
    }

    #[test]
    fn ece_perfectly_wrong_calibration_is_one() {
        let pairs = vec![(1.0f32, false), (1.0, false)];
        assert!((ece_10bin(&pairs) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn percentile_basic_order() {
        let v = vec![5.0, 1.0, 3.0, 2.0, 4.0];
        assert_eq!(percentile(&v, 50.0), 3.0);
        assert_eq!(percentile(&v, 100.0), 5.0);
        assert_eq!(percentile(&v, 0.0), 1.0);
    }

    #[test]
    fn top_k_counts_hits() {
        let rankings = vec![
            vec!["a".into(), "b".into(), "c".into()],
            vec!["x".into(), "y".into(), "z".into()],
        ];
        let gold = vec!["b".to_string(), "z".to_string()];
        assert_eq!(top_k_accuracy(&rankings, &gold, 1), 0.0);
        assert_eq!(top_k_accuracy(&rankings, &gold, 2), 0.5);
    }

    #[test]
    fn overlap_counts_shared_tokens_not_stopwords() {
        assert_eq!(
            lexical_overlap("revert to the previous template", "rollback"),
            0
        );
        assert!(lexical_overlap("revert to the previous template", "revert deployment") >= 1);
    }

    #[test]
    fn parse_commands_reads_corpus_format() {
        let dir = std::env::temp_dir().join(format!("physis-bench-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.prim");
        std::fs::write(
            &file,
            "id: x.sample\nkind: rust\ntitle: Sample\naliases: demo, sample tool\ncommands:\n  - sample run => verify the sample works\n  - sample check => confirm invariants hold\ninvariant: stays true\n",
        )
        .unwrap();
        let mut cmds = Vec::new();
        parse_commands(&file, &mut cmds);
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].cmd, "sample run");
        assert_eq!(cmds[0].reason, "verify the sample works");
        assert_eq!(cmds[0].title, "Sample");
        assert!(cmds[0].aliases.contains("demo"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tool_rules_never_fire_on_foreign_keywords() {
        let engine = deterministic_rules_engine();
        let state = State {
            description: "unrelated chatter".into(),
            refs: vec![],
            metrics: BTreeMap::new(),
        };
        let opts: Vec<OptionCandidate> = TOOLS
            .iter()
            .map(|(id, d)| OptionCandidate {
                id: id.to_string(),
                semantic_description: d.to_string(),
                tags: vec![],
            })
            .collect();
        assert!(engine.choose(&state, &opts).unwrap().is_none());
    }

    #[test]
    fn intent_table_covers_all_kinds() {
        let kinds: std::collections::BTreeSet<&str> =
            INTENT_TASKS.iter().map(|(_, k)| *k).collect();
        assert_eq!(kinds.len(), 5);
        for (u, gold) in INTENT_TASKS {
            assert_eq!(classify_intent_local(u), *gold, "utterance: {u}");
        }
    }

    #[test]
    fn live_bench_reports_and_writes_json_when_run() {
        // Not #[ignore]: the deterministic arms are offline and cheap; the
        // neural arms self-skip when weights/features are absent. The JSON is
        // only written when an explicit out path is supplied (the #[ignore]d
        // writer test below does that).
        let report = run_system_one_bench(None).expect("bench runs offline");
        assert!(report
            .tasks
            .iter()
            .any(|t| t.arm.starts_with("A ") && !t.skipped));
    }

    #[test]
    #[ignore = "writes committed results; run explicitly: cargo test -p physis-cognition --features embed-local,causal-local -- --ignored"]
    fn write_committed_results_json() {
        let out = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../experiments/cognition/results/system_one_bench.json");
        let report = run_system_one_bench(Some(&out)).expect("bench run");
        assert!(out.is_file(), "results JSON written to {}", out.display());
        assert!(!report.tasks.is_empty());
    }

    /// C1 follow-up: the command-selection arm escalates on 24.1% of cases.
    /// Before claiming a compiled procedure can serve them, measure WHY:
    /// exact repeats (a cache/compiled rule could serve), low-confidence but
    /// correct (threshold conservatism), or wrong/abstained (ranking problem).
    #[test]
    #[ignore = "writes a receipt; run explicitly with --ignored --nocapture"]
    fn characterize_command_selection_escalations() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let corpus = manifest.join("../../corpus");
        let cmds = load_corpus_commands(&corpus);
        assert!(cmds.len() >= 3, "corpus commands not found");
        let n = cmds.len();
        let oracle = std::sync::Arc::new(OverlapOracle);
        let engine = TransitionCacheEngine::new(oracle, 0.0);
        let cascade = Cascade::new(
            vec![std::sync::Arc::new(engine) as std::sync::Arc<dyn DecisionEngine>],
            0.90,
            0.60,
        );

        #[derive(serde::Serialize)]
        struct Case {
            command: String,
            escalated: bool,
            correct: bool,
            abstained: bool,
            confidence: f32,
            margin: f32,
            selected: Option<String>,
            signature: String,
        }

        let mut cases: Vec<Case> = Vec::with_capacity(n);
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut exact_repeats = 0usize;
        for (i, c) in cmds.iter().enumerate() {
            let d1 = &cmds[(i + 7) % n];
            let d2 = &cmds[(i + 13) % n];
            let distractors: Vec<&CorpusCommand> = [d1, d2]
                .iter()
                .copied()
                .filter(|d| d.cmd != c.cmd)
                .collect();
            let mut opts: Vec<(String, String)> = distractors
                .iter()
                .map(|d| (d.cmd.clone(), cmd_context(d)))
                .collect();
            opts.push((c.cmd.clone(), cmd_context(c)));
            let options: Vec<OptionCandidate> = opts
                .iter()
                .map(|(id, desc)| OptionCandidate {
                    id: id.clone(),
                    semantic_description: desc.clone(),
                    tags: vec![],
                })
                .collect();
            let state = State {
                description: format!("{} — {} {}", c.reason, c.title, c.aliases),
                refs: opts.iter().map(|(id, d)| format!("{id}|{d}")).collect(),
                metrics: BTreeMap::new(),
            };
            let mut ids: Vec<String> = options.iter().map(|o| o.id.clone()).collect();
            ids.sort();
            let signature = format!("{}|{}", state.description, ids.join(","));
            if !seen.insert(signature.clone()) {
                exact_repeats += 1;
            }
            let trace = cascade.decide(&state, &options);
            let mut probs = trace.candidates.clone();
            probs.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            let top1 = probs.first().map(|(_, p)| *p).unwrap_or(0.0);
            let top2 = probs.get(1).map(|(_, p)| *p).unwrap_or(0.0);
            cases.push(Case {
                command: c.cmd.clone(),
                escalated: trace.escalated,
                correct: trace.decision.selected.as_deref() == Some(c.cmd.as_str()),
                abstained: trace.decision.selected.is_none(),
                confidence: trace.decision.confidence,
                margin: top1 - top2,
                selected: trace.decision.selected.clone(),
                signature,
            });
        }

        let escalated: Vec<&Case> = cases.iter().filter(|c| c.escalated).collect();
        let escalated_correct = escalated.iter().filter(|c| c.correct).count();
        let escalated_wrong = escalated
            .iter()
            .filter(|c| !c.correct && !c.abstained)
            .count();
        let escalated_abstained = escalated.iter().filter(|c| c.abstained).count();
        // An exact-repeat escalation is the only case an exact-signature
        // compiled procedure could serve without generalising.
        let escalated_repeat = escalated
            .iter()
            .filter(|c| cases.iter().filter(|x| x.signature == c.signature).count() > 1)
            .count();
        let close_margin = escalated.iter().filter(|c| c.margin < 0.10).count();
        let report = serde_json::json!({
            "task": "command_selection",
            "arm": "A deterministic",
            "n": n,
            "escalated": escalated.len(),
            "escalation_rate": escalated.len() as f64 / n as f64,
            "escalated_correct": escalated_correct,
            "escalated_wrong": escalated_wrong,
            "escalated_abstained": escalated_abstained,
            "escalated_close_margin_lt_0_10": close_margin,
            "exact_repeat_cases": exact_repeats,
            "escalated_exact_repeats": escalated_repeat,
            "verdict": "exact repeats cannot be served by a compiled procedure on this synthetic distribution; classify real traces before claiming a reduction",
        });
        let out =
            manifest.join("../../experiments/cognition/results/command_selection_escalations.json");
        std::fs::write(&out, serde_json::to_string_pretty(&report).unwrap() + "\n")
            .expect("write escalation characterization");
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
        assert_eq!(
            escalated_correct + escalated_wrong + escalated_abstained,
            escalated.len(),
            "every escalated case must be classified exactly once"
        );
        assert!(
            !escalated.is_empty() && escalated.len() < n,
            "non-vacuous escalation set"
        );
    }

    /// CAL-1: accept-threshold calibration curve for command_selection.
    /// Sweeps the cascade accept threshold over the SAME corpus distribution and
    /// records (threshold, accuracy, escalation_rate, ece) — no engine change.
    /// Builds on RD-C1-CHAR (#236): escalation there was threshold conservatism
    /// (25/26 correct, 0 exact repeats), so the question is where the
    /// accuracy/escalation trade-off sits, not whether to add a mechanism.
    /// Run: cargo test -p physis-cognition --lib bench::calibration -- --ignored --nocapture
    #[test]
    #[ignore = "writes calibration curve; run explicitly"]
    fn calibration_curve_command_selection() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let corpus = manifest.join("../../corpus");
        let cmds = load_corpus_commands(&corpus);
        assert!(
            cmds.len() >= 3,
            "corpus commands needed for a non-vacuous curve"
        );
        let n = cmds.len();
        let oracle = std::sync::Arc::new(OverlapOracle);

        let cases: Vec<(State, Vec<OptionCandidate>, String)> = cmds
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let d1 = &cmds[(i + 7) % n];
                let d2 = &cmds[(i + 13) % n];
                let distractors: Vec<&CorpusCommand> = [d1, d2]
                    .iter()
                    .copied()
                    .filter(|d| d.cmd != c.cmd)
                    .collect();
                let mut opts: Vec<(String, String)> = distractors
                    .iter()
                    .map(|d| (d.cmd.clone(), cmd_context(d)))
                    .collect();
                opts.push((c.cmd.clone(), cmd_context(c)));
                let options: Vec<OptionCandidate> = opts
                    .iter()
                    .map(|(id, desc)| OptionCandidate {
                        id: id.clone(),
                        semantic_description: desc.clone(),
                        tags: vec![],
                    })
                    .collect();
                let state = State {
                    description: format!("{} — {} {}", c.reason, c.title, c.aliases),
                    refs: opts.iter().map(|(id, d)| format!("{id}|{d}")).collect(),
                    metrics: BTreeMap::new(),
                };
                (state, options, c.cmd.clone())
            })
            .collect();

        let mut curve = Vec::new();
        for accept in [0.50_f64, 0.60, 0.70, 0.80, 0.90, 0.95] {
            let engine = TransitionCacheEngine::new(oracle.clone(), 0.0);
            let cascade = Cascade::new(
                vec![std::sync::Arc::new(engine) as std::sync::Arc<dyn DecisionEngine>],
                accept as f32,
                0.60,
            );
            let mut correct = 0usize;
            let mut escalated = 0usize;
            let mut pairs: Vec<(f32, bool)> = Vec::new();
            for (state, options, gold) in &cases {
                let trace = cascade.decide(state, options);
                if trace.escalated {
                    escalated += 1;
                }
                let hit = trace.decision.selected.as_deref() == Some(gold.as_str());
                if hit {
                    correct += 1;
                }
                pairs.push((trace.decision.confidence, hit));
            }
            curve.push(serde_json::json!({
                "accept": accept,
                "n": n,
                "accuracy": correct as f64 / n as f64,
                "escalation_rate": escalated as f64 / n as f64,
                "ece": ece_10bin(&pairs),
            }));
        }

        for w in curve.windows(2) {
            let a = w[0]["escalation_rate"].as_f64().unwrap();
            let b = w[1]["escalation_rate"].as_f64().unwrap();
            assert!(
                b >= a - 1e-9,
                "escalation must not fall as accept rises: {a} -> {b}"
            );
        }
        let p90 = curve
            .iter()
            .find(|c| c["accept"].as_f64() == Some(0.90))
            .unwrap();
        assert!(
            (p90["accuracy"].as_f64().unwrap() - 0.991).abs() < 0.02,
            "0.90 accuracy must match the ~0.991 baseline: {p90}"
        );

        let out = manifest.join("../../experiments/cognition/results/calibration_curve.json");
        std::fs::create_dir_all(out.parent().unwrap()).unwrap();
        let report = serde_json::json!({
            "task": "command_selection",
            "campaign": "physis-rd-perpetual",
            "operation": "RD-CAL-1",
            "builds_on": "RD-C1-CHAR (PR #236)",
            "engine_changed": false,
            "curve": curve,
        });
        std::fs::write(&out, serde_json::to_string_pretty(&report).unwrap() + "\n").unwrap();
        eprintln!("CAL-1 curve written to {}", out.display());
        for c in &curve {
            eprintln!(
                "accept={:.2} acc={:.3} esc={:.3} ece={:.3}",
                c["accept"].as_f64().unwrap(),
                c["accuracy"].as_f64().unwrap(),
                c["escalation_rate"].as_f64().unwrap(),
                c["ece"].as_f64().unwrap()
            );
        }
    }

    /// CAL-2: held-out validation of the CAL-1 calibration finding.
    /// CAL-1 measured the full corpus; this measures a DISJOINT held-out subset
    /// (every third command) with distractors still drawn from the full corpus,
    /// to test whether "accuracy flat while escalation rises with accept"
    /// generalizes across cases rather than being an artifact of the full set.
    /// Still the synthetic corpus — real-trace validation remains future work.
    /// Run: cargo test -p physis-cognition --lib calibration_curve_held_out -- --ignored --nocapture
    #[test]
    #[ignore = "writes held-out calibration curve; run explicitly"]
    fn calibration_curve_held_out() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let corpus = manifest.join("../../corpus");
        let cmds = load_corpus_commands(&corpus);
        assert!(
            cmds.len() >= 30,
            "need a corpus large enough for a non-vacuous held-out split"
        );
        let n = cmds.len();
        let oracle = std::sync::Arc::new(OverlapOracle);

        // Held-out cases: every third command. Distractors come from the full
        // corpus so difficulty is comparable to the CAL-1 full-set measurement.
        let held: Vec<usize> = (0..n).filter(|i| i % 3 == 2).collect();
        assert!(held.len() >= 10, "held-out subset must be non-vacuous");
        let cases: Vec<(State, Vec<OptionCandidate>, String)> = held
            .iter()
            .map(|&i| {
                let c = &cmds[i];
                let d1 = &cmds[(i + 7) % n];
                let d2 = &cmds[(i + 13) % n];
                let distractors: Vec<&CorpusCommand> = [d1, d2]
                    .iter()
                    .copied()
                    .filter(|d| d.cmd != c.cmd)
                    .collect();
                let mut opts: Vec<(String, String)> = distractors
                    .iter()
                    .map(|d| (d.cmd.clone(), cmd_context(d)))
                    .collect();
                opts.push((c.cmd.clone(), cmd_context(c)));
                let options: Vec<OptionCandidate> = opts
                    .iter()
                    .map(|(id, desc)| OptionCandidate {
                        id: id.clone(),
                        semantic_description: desc.clone(),
                        tags: vec![],
                    })
                    .collect();
                let state = State {
                    description: format!("{} — {} {}", c.reason, c.title, c.aliases),
                    refs: opts.iter().map(|(id, d)| format!("{id}|{d}")).collect(),
                    metrics: BTreeMap::new(),
                };
                (state, options, c.cmd.clone())
            })
            .collect();
        let hn = cases.len();

        let mut curve = Vec::new();
        for accept in [0.50_f64, 0.60, 0.70, 0.80, 0.90, 0.95] {
            let engine = TransitionCacheEngine::new(oracle.clone(), 0.0);
            let cascade = Cascade::new(
                vec![std::sync::Arc::new(engine) as std::sync::Arc<dyn DecisionEngine>],
                accept as f32,
                0.60,
            );
            let mut correct = 0usize;
            let mut escalated = 0usize;
            let mut pairs: Vec<(f32, bool)> = Vec::new();
            for (state, options, gold) in &cases {
                let trace = cascade.decide(state, options);
                if trace.escalated {
                    escalated += 1;
                }
                let hit = trace.decision.selected.as_deref() == Some(gold.as_str());
                if hit {
                    correct += 1;
                }
                pairs.push((trace.decision.confidence, hit));
            }
            curve.push(serde_json::json!({
                "accept": accept,
                "n": hn,
                "accuracy": correct as f64 / hn as f64,
                "escalation_rate": escalated as f64 / hn as f64,
                "ece": ece_10bin(&pairs),
            }));
        }

        for w in curve.windows(2) {
            let a = w[0]["escalation_rate"].as_f64().unwrap();
            let b = w[1]["escalation_rate"].as_f64().unwrap();
            assert!(
                b >= a - 1e-9,
                "held-out escalation must not fall as accept rises: {a} -> {b}"
            );
        }
        // Does the CAL-1 finding generalize? Accuracy spread across thresholds.
        let accs: Vec<f64> = curve
            .iter()
            .map(|c| c["accuracy"].as_f64().unwrap())
            .collect();
        let acc_min = accs.iter().cloned().fold(f64::INFINITY, f64::min);
        let acc_max = accs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let acc_spread = acc_max - acc_min;
        let esc_low = curve[0]["escalation_rate"].as_f64().unwrap();
        let esc_high = curve
            .iter()
            .find(|c| c["accept"].as_f64() == Some(0.90))
            .unwrap()["escalation_rate"]
            .as_f64()
            .unwrap();
        // The finding generalizes if accuracy is ~flat (spread < 0.02) while
        // escalation rises materially from accept 0.50 to 0.90.
        let generalizes = acc_spread < 0.02 && esc_high > esc_low + 0.05;

        let out =
            manifest.join("../../experiments/cognition/results/calibration_curve_heldout.json");
        std::fs::create_dir_all(out.parent().unwrap()).unwrap();
        let report = serde_json::json!({
            "task": "command_selection",
            "campaign": "physis-rd-perpetual",
            "operation": "RD-CAL-2",
            "builds_on": "RD-CAL-1 (PR #237)",
            "engine_changed": false,
            "held_out_n": hn,
            "full_n": n,
            "split": "every third command held out; distractors from full corpus",
            "accuracy_spread": acc_spread,
            "escalation_at_0_50": esc_low,
            "escalation_at_0_90": esc_high,
            "cal1_finding_generalizes": generalizes,
            "scope": "synthetic corpus held-out split; real-trace validation still future",
            "curve": curve,
        });
        std::fs::write(&out, serde_json::to_string_pretty(&report).unwrap() + "\n").unwrap();
        eprintln!("CAL-2 held-out (n={hn}) generalizes={generalizes} acc_spread={acc_spread:.3} esc {esc_low:.3}->{esc_high:.3}");
        for c in &curve {
            eprintln!(
                "accept={:.2} acc={:.3} esc={:.3} ece={:.3}",
                c["accept"].as_f64().unwrap(),
                c["accuracy"].as_f64().unwrap(),
                c["escalation_rate"].as_f64().unwrap(),
                c["ece"].as_f64().unwrap()
            );
        }
    }
}
