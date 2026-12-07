//! Cheat sheet: the whole track on one budgeted screen.
//!
//! The one-line view of every primitive is the cheapest thing the corpus can
//! emit, and it is the right shape for reviewing an hour before an interview:
//! `id — invariant` per line, recipe names included, commands optional. Deep
//! material is never inlined here; `:prim <id> --depth deep` is the on-demand
//! path.

use physis_query::budget::count_tokens;

use crate::corpus::Corpus;
use crate::primitive::one_line;
use crate::quiz::canonical_track;

/// Default budget for a cheat sheet.
pub const DEFAULT_CHEAT_BUDGET: usize = 900;

/// Kinds covered by a track name.
pub fn kinds_of_track(track: &str) -> Vec<String> {
    match canonical_track(track).as_str() {
        "rust" => vec!["rust".to_string()],
        "kubernetes" => vec!["kubernetes".to_string()],
        "architecture" => vec!["design".to_string(), "architecture".to_string()],
        "design" => vec!["design".to_string()],
        _ => Vec::new(), // mixed/unknown → everything
    }
}

/// Render the cheat sheet for a track under a hard budget.
pub fn cheatsheet(corpus: &Corpus, track: &str, budget: usize, with_commands: bool) -> String {
    let canonical = canonical_track(track);
    let kinds = kinds_of_track(track);
    let any_kind = kinds.is_empty();
    let include_recipes = any_kind || canonical == "architecture";
    let mut lines: Vec<String> = Vec::new();
    for p in corpus.primitives() {
        if !any_kind && !kinds.contains(&p.kind) {
            continue;
        }
        let mut line = format!("{} — {}", p.id, one_line(p.invariant()));
        if with_commands {
            if let Some(c) = p.commands().first() {
                line.push_str(&format!(" | $ {}", c.cmd));
            }
        }
        lines.push(line);
    }
    if include_recipes {
        for r in corpus.recipes() {
            lines.push(format!("{} — {}", r.id, one_line(r.invariant())));
        }
    }

    let mut out = format!(
        "CHEATSHEET {} ({} lines · corpus {} · budget {}{})\n",
        canonical,
        lines.len(),
        crate::compose::short_hash(corpus.fingerprint()),
        budget,
        if with_commands { " · commands" } else { "" }
    );
    let mut tokens = count_tokens(&out);
    let mut shown = 0usize;
    let mut truncated = false;
    for l in &lines {
        let cost = count_tokens(l) + 1;
        if tokens + cost > budget {
            truncated = true;
            continue;
        }
        tokens += cost;
        shown += 1;
        out.push_str(&format!("  {l}\n"));
    }
    out.push_str(&format!(
        "  [{shown}/{} lines · {tokens} tokens of {budget} budget{}] · deep detail: :prim <id> --depth deep\n",
        lines.len(),
        if truncated { " · truncated" } else { "" }
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::test_support::temp_corpus;

    const K8S: &str = "\
id: k8s.deployment
kind: kubernetes
title: Deployment
invariant: Replica count is declared; the controller converges pods to it.
answer_30s: Declare replicas and let the controller own the ReplicaSets.
commands:
  - kubectl rollout status deployment/api => is the new ReplicaSet healthy yet?
";
    const RUST: &str = "\
id: rust.arc
kind: rust
title: Arc<T>
invariant: Arc keeps one value alive until the last handle drops.
answer_30s: Share immutable ownership across tasks with reference counting.
";
    const RECIPE: &str = "\
id: recipe.stateless-http-service
kind: recipe
title: Stateless HTTP service
invariant: Every replica is interchangeable; capacity is the only variable.
question: how would you run a stateless http service?
compose:
  - k8s.deployment => replicas converge and roll without downtime
";

    fn corpus() -> (tempfile::TempDir, Corpus) {
        let dir = temp_corpus(&[
            ("k8s/deployment.prim", K8S),
            ("rust/arc.prim", RUST),
            ("recipes/http.prim", RECIPE),
        ]);
        let c = Corpus::load(dir.path()).unwrap();
        (dir, c)
    }

    #[test]
    fn track_filters_by_kind() {
        let (_d, c) = corpus();
        let k8s = cheatsheet(&c, "k8s", 900, false);
        assert!(k8s.contains("k8s.deployment"));
        assert!(!k8s.contains("rust.arc"));
        let rust = cheatsheet(&c, "rust", 900, false);
        assert!(rust.contains("rust.arc"));
        assert!(!rust.contains("k8s.deployment"));
        let mixed = cheatsheet(&c, "mixed", 900, false);
        assert!(mixed.contains("rust.arc") && mixed.contains("k8s.deployment"));
        assert!(mixed.contains("recipe.stateless-http-service"));
    }

    #[test]
    fn commands_are_optional_and_invariant_is_always_present() {
        let (_d, c) = corpus();
        assert!(!cheatsheet(&c, "k8s", 900, false).contains("kubectl rollout status"));
        let with = cheatsheet(&c, "k8s", 900, true);
        assert!(with.contains("kubectl rollout status deployment/api"));
        assert!(with.contains("Replica count is declared"));
    }

    #[test]
    fn budget_is_hard_and_truncation_is_reported() {
        let (_d, c) = corpus();
        let tiny = cheatsheet(&c, "mixed", 24, false);
        let body = tiny
            .lines()
            .take_while(|l| !l.trim_start().starts_with('['))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(count_tokens(&body) <= 24, "{body}");
        assert!(tiny.contains("truncated"), "{tiny}");
    }

    #[test]
    fn empty_track_still_renders_the_accounting_line() {
        let (_d, c) = corpus();
        // `architecture` covers design/architecture primitives; this fixture has
        // none, so only the recipe line (and the accounting) remains.
        let arch = cheatsheet(&c, "architecture", 900, false);
        assert!(arch.contains("recipe.stateless-http-service"), "{arch}");
        assert!(arch.contains("1/1 lines"), "{arch}");
    }
}
