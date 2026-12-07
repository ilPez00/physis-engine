//! Quiz mode: ask a real interview question, then grade the answer against the
//! concepts the item declares.
//!
//! Honesty rule: grading is a **lexical coverage check over declared concepts**
//! (`expects` / `misuse` fields), not a semantic judgement about the answer.
//! It cannot tell whether a sentence is true — it can only tell you which
//! declared concepts you did not mention and which declared misuses you walked
//! into. The rendered output says exactly that, so nobody mistakes the score
//! for understanding.
//!
//! Selection is deterministic: `(track, seed)` hashes to an index, so the same
//! call twice asks the same question (testable) while a rotating seed walks the
//! set.

use physis_kernel::stable_id;

use crate::corpus::Corpus;
use crate::primitive::{one_line, Command, Primitive};
use crate::retrieve::normalize;

/// Tracks accepted by `:quiz`. `mixed` means "any item".
pub const TRACKS: &[&str] = &["rust", "kubernetes", "architecture", "design", "mixed"];

/// One prepared question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuizQuestion {
    pub id: String,
    pub track: String,
    pub question: String,
    /// Concepts a strong answer contains.
    pub expects: Vec<String>,
    /// Declared misuses: `pattern => why it is wrong`.
    pub misuse: Vec<Command>,
    pub follow_ups: Vec<String>,
    pub related: Vec<String>,
    /// Optional model answer (deep payload; only shown on reveal).
    pub answer: Option<String>,
    pub hints: Vec<String>,
}

/// What `:quiz <track>` keeps between calls: the pending question and how many
/// have been asked (the rotation seed input).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuizState {
    pub pending: Option<String>,
    pub asked: usize,
}

impl QuizState {
    /// Seed for the next [`quiz_ask`] call: it rotates as questions are asked.
    pub fn next_seed(&self) -> u64 {
        self.asked as u64
    }
    /// Record the question that was just asked.
    pub fn remember(&mut self, item_id: &str) {
        self.pending = Some(item_id.to_string());
        self.asked += 1;
    }
}

/// Normalize a requested track: `k8s` → `kubernetes`, `system-design` →
/// `architecture`.
pub fn canonical_track(track: &str) -> String {
    match track.trim().to_ascii_lowercase().as_str() {
        "k8s" | "kube" | "kubernetes" => "kubernetes".to_string(),
        "system-design" | "systemdesign" | "arch" | "architecture" => "architecture".to_string(),
        "rust" | "tokio" => "rust".to_string(),
        "design" | "concepts" => "design".to_string(),
        "mixed" | "all" | "" => "mixed".to_string(),
        other => other.to_string(),
    }
}

/// Does an item belong to the requested track? `mixed` matches everything.
pub fn track_matches(item_track: &str, requested: &str) -> bool {
    let want = canonical_track(requested);
    want == "mixed" || item_track == want
}

/// Pick a question: deterministic in `(track, seed)`, so tests are stable and
/// repeated calls rotate through the set.
pub fn quiz_ask(corpus: &Corpus, track: &str, seed: u64) -> Option<QuizQuestion> {
    let mut items: Vec<&Primitive> = corpus
        .quiz_items()
        .filter(|p| track_matches(p.text("track").unwrap_or(""), track))
        .collect();
    items.sort_by(|a, b| a.id.cmp(&b.id));
    if items.is_empty() {
        return None;
    }
    let pick = stable_id(&[&canonical_track(track), &seed.to_string()]);
    let n = u64::from_str_radix(&pick[..8], 16).unwrap_or(0) as usize % items.len();
    Some(to_question(items[n]))
}

/// Build a question from a quiz primitive.
pub fn to_question(p: &Primitive) -> QuizQuestion {
    QuizQuestion {
        id: p.id.clone(),
        track: p.text("track").unwrap_or("mixed").to_string(),
        question: p.text("question").unwrap_or(&p.title).to_string(),
        expects: p.multi("expects"),
        misuse: p.misuse(),
        follow_ups: p.follow_ups(),
        related: p.related(),
        answer: p
            .block("answer")
            .or_else(|| p.text("answer"))
            .map(str::to_string),
        hints: p.multi("hints"),
    }
}

/// Grading outcome for one answer.
#[derive(Debug, Clone, PartialEq)]
pub struct QuizResult {
    /// Declared concepts that were not mentioned.
    pub missing: Vec<String>,
    /// Declared misuses the answer walked into.
    pub misused: Vec<Command>,
    /// Declared concepts the answer covered.
    pub strong: Vec<String>,
    pub follow_ups: Vec<String>,
    /// Primitive ids worth re-reading, derived from the missing concepts.
    pub review: Vec<String>,
    /// `strong / expects`, measured — not a quality judgement.
    pub coverage: f32,
    /// False when the answer was empty (nothing to grade).
    pub graded: bool,
    /// Who judged the answer: `lexical`, or `llm:<model>` when a model filled
    /// in the declared rubric. Never a silent upgrade.
    pub graded_by: String,
    /// Bounded model commentary (only on the LLM path).
    pub notes: Option<String>,
    /// Labels the model produced that the item never declared: reported, never
    /// merged into the verdict.
    pub ignored: Vec<String>,
    /// Why the LLM path did not run, when it was requested and failed.
    pub llm_error: Option<String>,
}

/// Fold separator characters to spaces so `rolling-update` matches
/// `rolling update` (and `--previous` matches `previous`). Applied to both
/// sides of every lexical comparison here: ids and flags are hyphenated,
/// human phrasing is not, and the quiz must not punish that difference.
fn fold_seps(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c == '-' || c == '_' || c == '.' {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Grade an answer against the declared concepts of a question.
pub fn grade(corpus: &Corpus, q: &QuizQuestion, answer: &str) -> QuizResult {
    let normalized = fold_seps(&normalize(answer));
    let covers = |term: &str| -> bool {
        let t = fold_seps(&normalize(term));
        if t.is_empty() {
            return false;
        }
        if normalized.contains(&t) {
            return true;
        }
        // Token containment: "arc mutex" is covered by "wrap it in an arc and a
        // mutex" even though the phrase is not contiguous.
        t.split_whitespace().all(|tok| {
            normalized
                .split_whitespace()
                .any(|w| w == tok || w.starts_with(tok) || tok.starts_with(w))
        })
    };

    let mut missing: Vec<String> = Vec::new();
    let mut strong: Vec<String> = Vec::new();
    for e in &q.expects {
        if covers(e) {
            strong.push(e.clone());
        } else {
            missing.push(e.clone());
        }
    }

    let misused: Vec<Command> = q
        .misuse
        .iter()
        .filter(|m| covers(&m.cmd))
        .cloned()
        .collect();

    let mut review: Vec<String> = Vec::new();
    for m in &missing {
        for id in review_for(corpus, m) {
            if !review.contains(&id) {
                review.push(id);
            }
        }
    }
    for r in &q.related {
        if !review.contains(r) {
            review.push(r.clone());
        }
    }
    review.truncate(6);

    let coverage = if q.expects.is_empty() {
        0.0
    } else {
        strong.len() as f32 / q.expects.len() as f32
    };

    QuizResult {
        missing,
        misused,
        strong,
        follow_ups: q.follow_ups.clone(),
        review,
        coverage,
        graded: !normalized.is_empty(),
        graded_by: "lexical".to_string(),
        notes: None,
        ignored: Vec::new(),
        llm_error: None,
    }
}

/// Grade with a model in the loop, falling back to (and reporting) the
/// lexical check.
///
/// The lexical pass stays the floor: it is deterministic, free, and cannot
/// invent a concept. The model may then *add* coverage it recognises and report
/// misuses the term matcher missed, but its vocabulary is validated against the
/// declared rubric and anything outside it lands in `ignored`. A failed call is
/// recorded in `llm_error` — never silently replaced by the lexical result.
#[cfg(feature = "llm")]
pub fn grade_with(
    corpus: &Corpus,
    q: &QuizQuestion,
    answer: &str,
    llm: Option<&mut crate::llm::Llm>,
) -> QuizResult {
    let mut result = grade(corpus, q, answer);
    let Some(llm) = llm else { return result };
    match llm.grade(q, answer) {
        Ok(v) => {
            for c in v.strong {
                if !result.strong.contains(&c) {
                    result.strong.push(c);
                }
            }
            result.missing.retain(|m| !result.strong.contains(m));
            for m in v.misused {
                if !result.misused.iter().any(|x| x.cmd == m.cmd) {
                    result.misused.push(m);
                }
            }
            result.coverage = if q.expects.is_empty() {
                0.0
            } else {
                result.strong.len() as f32 / q.expects.len() as f32
            };
            result.graded_by = format!("llm:{}", v.model);
            if !v.notes.trim().is_empty() {
                result.notes = Some(v.notes);
            }
            result.ignored = v.ignored;
        }
        Err(e) => {
            result.llm_error = Some(e);
        }
    }
    result
}

/// Primitives worth re-reading for a missing concept.
///
/// Matching is restricted to curated vocabulary -- id, title, aliases and tags
/// -- not the free text body. Free-text matching produced plausible-looking
/// but useless references (a missing "scope" pointing at a semaphore because
/// the word "release" appears in its prose), and a review list that cannot be
/// trusted is worse than a short one. When nothing matches, the question's own
/// authored `related` set is what the caller sees (see [`grade`]).
fn review_for(corpus: &Corpus, missing: &str) -> Vec<String> {
    let t = fold_seps(&normalize(missing));
    let tokens: Vec<&str> = t.split_whitespace().collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for p in corpus.primitives() {
        let vocab = fold_seps(&normalize(&format!(
            "{} {} {} {}",
            p.id,
            p.title,
            p.aliases().join(" "),
            p.tags().join(" ")
        )));
        let words: Vec<&str> = vocab.split_whitespace().collect();
        let hit = if tokens.len() == 1 {
            words.contains(&tokens[0])
        } else {
            vocab.contains(&t)
                || tokens.iter().all(|tok| {
                    words
                        .iter()
                        .any(|w| w == tok || w.starts_with(tok) || tok.starts_with(w))
                })
        };
        if hit {
            out.push(p.id.clone());
        }
    }
    out.sort();
    out.truncate(3);
    out
}

/// Render the question before an answer is given.
pub fn render_question(q: &QuizQuestion, state: &QuizState) -> String {
    let mut out = format!("QUIZ [{}] {}\nQ: {}\n", q.track, q.id, q.question);
    if !q.hints.is_empty() {
        out.push_str("HINT\n");
        for h in &q.hints {
            out.push_str(&format!("  - {h}\n"));
        }
    }
    out.push_str(&format!(
        "  [asked {} · {} declared concepts · answer with `:quiz grade <your answer>`]\n",
        state.asked,
        q.expects.len()
    ));
    out
}

/// Render the graded result in the shape the spec asks for.
pub fn render_result(corpus: &Corpus, q: &QuizQuestion, r: &QuizResult) -> String {
    fn section(title: &str, rows: Vec<String>) -> String {
        if rows.is_empty() {
            return String::new();
        }
        let mut s = format!("{title}\n");
        for row in rows {
            s.push_str(&format!("  - {row}\n"));
        }
        s
    }

    let mut out = format!("QUIZ [{}] {}\nQ: {}\n\n", q.track, q.id, q.question);
    out.push_str(&section("MISSING CONCEPTS", r.missing.clone()));
    out.push_str(&section(
        "MISUSED CONCEPTS",
        r.misused
            .iter()
            .map(|m| format!("{} => {}", m.cmd, m.intent))
            .collect(),
    ));
    out.push_str(&section("STRONG PARTS", r.strong.clone()));
    out.push_str(&section("EXPECTED FOLLOW-UP", r.follow_ups.clone()));
    out.push_str(&section(
        "PRIMITIVES TO REVIEW",
        r.review
            .iter()
            .map(|id| match corpus.by_id(id) {
                Some(p) => format!("{} — {}", p.id, one_line(p.invariant())),
                None => id.clone(),
            })
            .collect(),
    ));
    out.push_str(&format!(
        "coverage {:.0}% ({}/{}) · lexical check over declared concepts, not a semantic judgement\n",
        r.coverage * 100.0,
        r.strong.len(),
        q.expects.len()
    ));
    // Provenance is printed, never assumed: a reader must be able to tell a
    // deterministic check from a model verdict, and see when the model failed.
    out.push_str(&format!("graded by {}\n", r.graded_by));
    if let Some(n) = &r.notes {
        out.push_str(&format!("  model notes: {n}\n"));
    }
    if !r.ignored.is_empty() {
        out.push_str(&format!(
            "  ignored labels outside the declared rubric: {}\n",
            r.ignored.join(", ")
        ));
    }
    if let Some(e) = &r.llm_error {
        out.push_str(&format!("  llm unavailable, graded lexically: {e}\n"));
    }

    if !r.graded {
        out.push_str("  note: empty answer — nothing was graded\n");
    }
    out
}

/// Reveal the model answer (deep payload, only on request).
pub fn render_reveal(q: &QuizQuestion) -> String {
    match &q.answer {
        Some(a) => format!("MODEL ANSWER ({})\n{}\n", q.id, a),
        None => format!("({}) no model answer authored for this item\n", q.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::test_support::temp_corpus;

    const QUIZ_ITEM: &str = "\
id: quiz.rust.shared-state
kind: quiz
track: rust
title: Shared state in async Rust
question: How do you share mutable state between Tokio tasks, and when would you not?
expects:
  - arc
  - mutex
  - channels
  - ownership
misuse:
  - arc mutex everywhere => serializes unrelated work and hides the real ownership boundary
follow_ups:
  - what happens if you hold a std MutexGuard across an await?
related:
  - rust.arc
  - rust.mutex
answer: |
  Prefer message passing; use Arc<Mutex<T>> when the state is genuinely shared
  and the critical section is small.
";
    const ARC: &str = "\
id: rust.arc
kind: rust
title: Arc<T>
invariant: Arc keeps one value alive until the last handle drops.
answer_30s: Share immutable ownership across tasks with reference counting.
";
    const MUTEX: &str = "\
id: rust.mutex
kind: rust
title: Mutex
invariant: A Mutex serializes access to the value it guards.
answer_30s: Guard the state, not the whole workflow.
";
    const SPAWN: &str = "\
id: rust.tokio-spawn
kind: rust
title: tokio::spawn
invariant: A spawned task runs independently until it completes or is cancelled.
answer_30s: Spawn work that must outlive the current future.
";

    fn fixture() -> (tempfile::TempDir, Corpus) {
        let dir = temp_corpus(&[
            ("quiz/shared-state.prim", QUIZ_ITEM),
            ("rust/arc.prim", ARC),
            ("rust/mutex.prim", MUTEX),
            ("rust/spawn.prim", SPAWN),
        ]);
        let corpus = Corpus::load(dir.path()).unwrap();
        (dir, corpus)
    }

    #[test]
    fn asking_is_deterministic_and_track_filtered() {
        let (_d, corpus) = fixture();
        let a = quiz_ask(&corpus, "rust", 0).unwrap();
        let b = quiz_ask(&corpus, "rust", 0).unwrap();
        assert_eq!(a.id, b.id);
        assert_eq!(a.track, "rust");
        assert!(
            quiz_ask(&corpus, "kubernetes", 0).is_none(),
            "no k8s items here"
        );
        assert!(
            quiz_ask(&corpus, "mixed", 0).is_some(),
            "mixed matches everything"
        );
        assert_eq!(canonical_track("k8s"), "kubernetes");
        assert_eq!(canonical_track("system-design"), "architecture");
    }

    #[test]
    fn state_remembers_the_pending_question_and_rotates_the_seed() {
        let (_d, corpus) = fixture();
        let mut state = QuizState::default();
        assert_eq!(state.next_seed(), 0);
        let first = quiz_ask(&corpus, "mixed", state.next_seed()).unwrap();
        state.remember(&first.id);
        assert_eq!(state.pending.as_deref(), Some(first.id.as_str()));
        assert_eq!(state.asked, 1);
        assert_eq!(
            state.next_seed(),
            1,
            "seed advances so the next ask rotates"
        );
    }

    #[test]
    fn grading_reports_strong_missing_and_misuse() {
        let (_d, corpus) = fixture();
        let q = quiz_ask(&corpus, "rust", 0).unwrap();
        let answer = "Use Arc and Mutex for the map. Arc mutex everywhere is fine because \
                      it always works.";
        let r = grade(&corpus, &q, answer);
        assert!(r.graded);
        assert!(r.strong.contains(&"arc".to_string()));
        assert!(r.strong.contains(&"mutex".to_string()));
        assert!(
            r.missing.contains(&"channels".to_string()),
            "{:?}",
            r.missing
        );
        assert!(r.missing.contains(&"ownership".to_string()));
        assert_eq!(r.misused.len(), 1, "{:?}", r.misused);
        assert!(r.coverage > 0.0 && r.coverage < 1.0);
        assert!(!r.follow_ups.is_empty());
        assert!(r.review.contains(&"rust.arc".to_string()), "{:?}", r.review);
    }

    #[test]
    fn a_complete_answer_covers_everything_and_triggers_no_misuse() {
        let (_d, corpus) = fixture();
        let q = quiz_ask(&corpus, "rust", 0).unwrap();
        let answer = "Prefer channels for ownership transfer; use Arc with a Mutex only when \
                      the state is truly shared.";
        let r = grade(&corpus, &q, answer);
        assert!(r.missing.is_empty(), "{:?}", r.missing);
        assert!(r.misused.is_empty());
        assert_eq!(r.coverage, 1.0);
    }

    #[test]
    fn empty_answer_is_not_graded_as_a_pass() {
        let (_d, corpus) = fixture();
        let q = quiz_ask(&corpus, "rust", 0).unwrap();
        let r = grade(&corpus, &q, "   ");
        assert!(!r.graded);
        assert_eq!(r.strong.len(), 0);
        assert_eq!(r.coverage, 0.0);
        let text = render_result(&corpus, &q, &r);
        assert!(text.contains("nothing was graded"), "{text}");
    }

    #[test]
    fn renders_required_sections_and_the_honesty_note() {
        let (_d, corpus) = fixture();
        let q = quiz_ask(&corpus, "rust", 0).unwrap();
        let r = grade(&corpus, &q, "arc mutex mutex mutex");
        let text = render_result(&corpus, &q, &r);
        for header in [
            "MISSING CONCEPTS",
            "STRONG PARTS",
            "EXPECTED FOLLOW-UP",
            "PRIMITIVES TO REVIEW",
        ] {
            assert!(text.contains(header), "{header} missing from {text}");
        }
        assert!(text.contains("not a semantic judgement"));
        assert!(render_question(&q, &QuizState::default()).contains("answer with `:quiz grade"));
        assert!(render_reveal(&q).contains("Prefer message passing"));
    }
}
