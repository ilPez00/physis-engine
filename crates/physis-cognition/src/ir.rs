//! Semantic IR: a minimal set of structural primitives mapped onto kernel
//! types rather than duplicating the world graph.
//!
//! "no giant ontology: a primitive is ADDED only when evidence shows a
//! recurring subgraph. `CertifiedPattern` mining in `physis-reasoning` is the
//! detector; extracting a new primitive is a future slice, out of scope here."
//!
//! References are seq/entity ids, never a second graph.

use serde::{Deserialize, Serialize};

/// Minimal structural IR — each variant carries only the identifiers it needs
/// (entity ids, observation/delta seq ids, candidate action ids) and nothing
/// richer.
///
/// Design note pinned from §1: **no giant ontology.** A `Primitive` is added
/// only when `CertifiedPattern` mining (in `physis-reasoning`) shows a
/// recurring subgraph in the observation log. The detector exists; the
/// extractor is a future slice, out of scope here. References are seq/entity
/// ids, never a second graph — they point into the existing snapshot or
/// observation log so there is nothing to re-mine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Primitive {
    /// EntityId "<kind>:<key>".
    Entity(String),
    /// (key, value) — `key` is the entity the property attaches to.
    Property(String, String),
    /// (predicate, target) — an edge reference.
    Relation(String, String),
    /// observation seq ref.
    Observe(String),
    /// state/entity refs.
    Desire(String),
    /// state/entity refs.
    Goal(String),
    /// state/entity refs.
    Commit(String),
    /// (cause-ref, effect-ref) — refs to observations/events/deltas.
    Cause(String, String),
    /// ref to an observation/event/delta.
    Enable(String),
    /// ref to an observation/event/delta.
    Prevent(String),
    /// multiple seq/entity refs.
    Compare(Vec<String>),
    /// candidate action ids.
    Choose(Vec<String>),
    /// action argv or action-ref.
    Action(String),
    /// delta seq refs — ref by seq, NO second graph.
    Result(Vec<String>),
    /// callers of x — entity/symbol id whose callers are queried.
    Callers(String),
    /// callees of x — symbols x calls (forward CALLS edges).
    Callees(String),
    /// state of x — entity id whose structural state is read.
    StateOf(String),
    /// depends on x — forward DEPENDS_ON edges from x.
    Depends(String),
    /// tests of x — tests related to x's defining file.
    Tests(String),
    /// diff of x — forward CHANGED_IN edges from x.
    Diff(String),
    /// check x — proposition/state id to verify, returns confidence.
    Check(String),
    /// run x — action argv or action-ref to execute (via exec/Reality Router).
    Run(String),
    /// remember x — observation/state ref to persist as experience.
    Remember(String),
    /// abstain with reason — explicit no-decision, never silent.
    Abstain(String),
    /// escalate with reason — route to costlier backend/human.
    Escalate(String),
}

/// Render a [`Primitive`] to a deterministic, stable string.
///
/// Table-driven template dispatch: every variant has an explicit template arm
/// (the `match` is exhaustive), so the function is total and never panics.
/// Output is stable across builds and is the canonical string form used for
/// log lines, observation bodies, and the MCP agent's verbose emit.
pub fn render(pr: &Primitive) -> String {
    match pr {
        Primitive::Entity(s) => format!("entity:{s}"),
        Primitive::Property(k, v) => format!("property:{k}={v}"),
        Primitive::Relation(p, t) => format!("relate:{p}->target:{t}"),
        Primitive::Observe(s) => format!("observe:{s}"),
        Primitive::Desire(s) => format!("desire:{s}"),
        Primitive::Goal(s) => format!("goal:{s}"),
        Primitive::Commit(s) => format!("commit:{s}"),
        Primitive::Cause(a, b) => format!("cause:{a}->{b}"),
        Primitive::Enable(s) => format!("enable:{s}"),
        Primitive::Prevent(s) => format!("prevent:{s}"),
        Primitive::Compare(items) => format!("compare:[{}]", join_seq(items)),
        Primitive::Choose(items) => format!("choose:[{}]", join_seq(items)),
        Primitive::Action(s) => format!("action:{s}"),
        Primitive::Result(items) => format!("result:[{}]", join_seq(items)),
        Primitive::Callers(s) => format!("callers:{s}"),
        Primitive::Callees(s) => format!("callees:{s}"),
        Primitive::StateOf(s) => format!("state:{s}"),
        Primitive::Depends(s) => format!("depends:{s}"),
        Primitive::Tests(s) => format!("tests:{s}"),
        Primitive::Diff(s) => format!("diff:{s}"),
        Primitive::Check(s) => format!("check:{s}"),
        Primitive::Run(s) => format!("run:{s}"),
        Primitive::Remember(s) => format!("remember:{s}"),
        Primitive::Abstain(s) => format!("abstain:{s}"),
        Primitive::Escalate(s) => format!("escalate:{s}"),
    }
}

/// Join a sequence of refs with commas — the canonical list rendering used by
/// [`render`] for the multi-value variants. Deterministic; empty list → "".
fn join_seq(items: &[String]) -> String {
    items.join(", ")
}

/// All identifier-like string payloads carried by a [`Primitive`] (entity ids,
/// seq ids, candidate ids). Small helper, useful for observation writing later:
/// the returned ids point into the existing snapshot / observation log so a
/// caller can emit an observation that references the exact entities involved
/// without constructing a second graph.
pub fn refs(pr: &Primitive) -> Vec<String> {
    match pr {
        Primitive::Entity(s) => vec![s.clone()],
        Primitive::Property(k, v) => vec![k.clone(), v.clone()],
        Primitive::Relation(p, t) => vec![p.clone(), t.clone()],
        Primitive::Observe(s) => vec![s.clone()],
        Primitive::Desire(s) => vec![s.clone()],
        Primitive::Goal(s) => vec![s.clone()],
        Primitive::Commit(s) => vec![s.clone()],
        Primitive::Cause(a, b) => vec![a.clone(), b.clone()],
        Primitive::Enable(s) => vec![s.clone()],
        Primitive::Prevent(s) => vec![s.clone()],
        Primitive::Compare(items) => items.clone(),
        Primitive::Choose(items) => items.clone(),
        Primitive::Action(s) => vec![s.clone()],
        Primitive::Result(items) => items.clone(),
        Primitive::Callers(s) => vec![s.clone()],
        Primitive::Callees(s) => vec![s.clone()],
        Primitive::StateOf(s) => vec![s.clone()],
        Primitive::Depends(s) => vec![s.clone()],
        Primitive::Tests(s) => vec![s.clone()],
        Primitive::Diff(s) => vec![s.clone()],
        Primitive::Check(s) => vec![s.clone()],
        Primitive::Run(s) => vec![s.clone()],
        Primitive::Remember(s) => vec![s.clone()],
        Primitive::Abstain(s) => vec![s.clone()],
        Primitive::Escalate(s) => vec![s.clone()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `render` must be total and deterministic: every variant has a fixed
    /// template, and the same input always yields the same output.
    #[test]
    fn render_is_total_and_deterministic() {
        let cases: Vec<(Primitive, &str)> = vec![
            (
                Primitive::Entity("physis-kernel".into()),
                "entity:physis-kernel",
            ),
            (
                Primitive::Property("k3s".into(), "down".into()),
                "property:k3s=down",
            ),
            (
                Primitive::Relation("DEPENDS_ON".into(), "serde".into()),
                "relate:DEPENDS_ON->target:serde",
            ),
            (Primitive::Observe("obs:42".into()), "observe:obs:42"),
            (Primitive::Desire("entity:k3s".into()), "desire:entity:k3s"),
            (Primitive::Goal("entity:k3s".into()), "goal:entity:k3s"),
            (Primitive::Commit("entity:k3s".into()), "commit:entity:k3s"),
            (
                Primitive::Cause("obs:7".into(), "obs:9".into()),
                "cause:obs:7->obs:9",
            ),
            (Primitive::Enable("obs:5".into()), "enable:obs:5"),
            (Primitive::Prevent("obs:6".into()), "prevent:obs:6"),
            (
                Primitive::Compare(vec!["obs:1".into(), "obs:2".into()]),
                "compare:[obs:1, obs:2]",
            ),
            (
                Primitive::Choose(vec!["restart k3s".into(), "redeploy k3s".into()]),
                "choose:[restart k3s, redeploy k3s]",
            ),
            (
                Primitive::Action("restart k3s".into()),
                "action:restart k3s",
            ),
            (
                Primitive::Result(vec!["delta:1".into(), "delta:2".into()]),
                "result:[delta:1, delta:2]",
            ),
            // Empty list variants render to an empty bracket body.
            (Primitive::Compare(vec![]), "compare:[]"),
            (Primitive::Choose(vec![]), "choose:[]"),
            (Primitive::Result(vec![]), "result:[]"),
            (Primitive::Callers("e:1".into()), "callers:e:1"),
            (Primitive::Callees("e:1".into()), "callees:e:1"),
            (Primitive::StateOf("entity:k3s".into()), "state:entity:k3s"),
            (Primitive::Depends("package:a".into()), "depends:package:a"),
            (
                Primitive::Tests("symbol:src/lib.rs::foo".into()),
                "tests:symbol:src/lib.rs::foo",
            ),
            (
                Primitive::Diff("file:src/lib.rs".into()),
                "diff:file:src/lib.rs",
            ),
            (Primitive::Check("svc=up".into()), "check:svc=up"),
            (Primitive::Run("restart k3s".into()), "run:restart k3s"),
            (Primitive::Remember("obs:7".into()), "remember:obs:7"),
            (
                Primitive::Abstain("no evidence".into()),
                "abstain:no evidence",
            ),
            (
                Primitive::Escalate("low confidence".into()),
                "escalate:low confidence",
            ),
        ];
        for (pr, expected) in cases {
            // Determinism.
            assert_eq!(render(&pr), expected, "render mismatch for {pr:?}");
            assert_eq!(render(&pr), render(&pr), "render not idempotent for {pr:?}");
        }
    }

    /// `refs` extracts every identifier payload per variant.
    #[test]
    fn refs_extraction() {
        assert_eq!(refs(&Primitive::Entity("e:1".into())), vec!["e:1"]);
        assert_eq!(
            refs(&Primitive::Property("k".into(), "v".into())),
            vec!["k", "v"]
        );
        assert_eq!(
            refs(&Primitive::Relation("rel".into(), "t".into())),
            vec!["rel", "t"]
        );
        assert_eq!(refs(&Primitive::Observe("obs:42".into())), vec!["obs:42"]);
        assert_eq!(
            refs(&Primitive::Cause("a".into(), "b".into())),
            vec!["a", "b"]
        );
        assert_eq!(refs(&Primitive::Compare(vec![])), Vec::<String>::new());
        assert_eq!(
            refs(&Primitive::Choose(vec!["x".into(), "y".into()])),
            vec!["x", "y"]
        );
        assert_eq!(refs(&Primitive::Result(vec!["r1".into()])), vec!["r1"]);
        assert_eq!(refs(&Primitive::Callers("e:1".into())), vec!["e:1"]);
        assert_eq!(refs(&Primitive::Callees("e:1".into())), vec!["e:1"]);
        assert_eq!(
            refs(&Primitive::Depends("package:a".into())),
            vec!["package:a"]
        );
        assert_eq!(refs(&Primitive::Tests("s".into())), vec!["s"]);
        assert_eq!(refs(&Primitive::Diff("f".into())), vec!["f"]);
    }
}
