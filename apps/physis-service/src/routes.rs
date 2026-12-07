//! The route contract: one row per path the praxis client calls.
//!
//! Cards here are **derived from the client**, not from memory: the list below is
//! exactly `praxis_webapp/src/lib/physisProClient.ts` as measured 2026-11-10, and
//! a test asserts nothing in the table is duplicated or missing a tier.
//!
//! | tier | meaning |
//! |---|---|
//! | `Now` | this engine answers it truthfully today |
//! | `NeedsConcepts` | the capability exists as a plan; `501` names the section |
//! | `Absent` | deliberately not built; `501` says why |
//!
//! A `Now` route that starts lying (returning zeros because a graph is missing)
//! moves to `NeedsConcepts`. That demotion is a code change with a test, not a
//! mood.

pub const MACHINE_PATH: &str = "/api/v1/machines/{name}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Now,
    NeedsConcepts,
    Absent,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Now => "available",
            Tier::NeedsConcepts => "absent: capability not landed",
            Tier::Absent => "absent: not planned",
        }
    }
}

#[derive(Debug)]
pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
    pub public: bool,
    pub tier: Tier,
    /// The plan section that lands this route, or the reason it never will.
    pub plan: &'static str,
    pub reason: &'static str,
}

const B: &str = "docs/plans/2026-11-10-praxis-engine-b-concepts-first.md";

pub const ROUTES: &[Route] = &[
    Route {
        method: "GET",
        path: "/health",
        public: true,
        tier: Tier::Now,
        plan: "",
        reason: "liveness plus the capability list, so a client can hide what this engine refuses",
    },
    Route {
        method: "GET",
        path: "/api/v1/embedder",
        public: true,
        tier: Tier::Now,
        plan: "",
        reason: "reports whichever embedder was selected, degraded or not",
    },
    Route {
        method: "GET",
        path: "/api/v1/machines",
        public: false,
        tier: Tier::Now,
        plan: "",
        reason: "roster from physis_machines::CATALOG",
    },
    Route {
        method: "POST",
        path: MACHINE_PATH,
        public: false,
        tier: Tier::Now,
        plan: "",
        reason: "pure half of a reducer; the graph half is named in the answer",
    },
    Route {
        method: "GET",
        path: "/api/v1/semiotic/grid",
        public: false,
        tier: Tier::Now,
        plan: "",
        reason: "axis only, activation 0 — no classified records loaded",
    },
    Route {
        method: "POST",
        path: "/api/v1/classify",
        public: false,
        tier: Tier::Now,
        plan: "",
        reason: "968-domain corpus, mapped mode axis; a degraded embedder answers \
                 kind=degraded instead of claiming a cell",
    },
    Route {
        method: "POST",
        path: "/api/v1/coherence/register",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B2 landed: beliefs are appended to the coherence log",
    },
    Route {
        method: "GET",
        path: "/api/v1/coherence/nodes",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B2 landed: semantic recall over stored beliefs",
    },
    Route {
        method: "GET",
        path: "/api/v1/coherence/nodes/all",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B2 landed: every stored belief for the tenant",
    },
    Route {
        method: "GET",
        path: "/api/v1/coherence/snapshot",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B2 landed: the folded graph plus its contradictions",
    },
    Route {
        method: "POST",
        path: "/api/v1/holarchy/edge",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B3 landed: containment is a `contains` edge on the same graph",
    },
    Route {
        method: "GET",
        path: "/api/v1/holarchy/snapshot",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B3 landed: containment folded as whole -> parts",
    },
    Route {
        method: "POST",
        path: "/api/v1/goals",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B4 landed: a goal is registered in its own log and classified at ingest",
    },
    Route {
        method: "GET",
        path: "/api/v1/pdca/plan",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B4 landed: planned vs unmeasured; a bar at 0 is never invented",
    },
    Route {
        method: "POST",
        path: "/api/v1/pdca/act",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B4 landed: a cycle is recorded; progress is measured from evidence or absent",
    },
    Route {
        method: "POST",
        path: "/api/v1/dream/generate",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B5 landed: candidates recombined from the board, seeded and reproducible; no goals means no dreams",
    },
    Route {
        method: "POST",
        path: "/api/v1/dream/grade",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "dream grading: an operator assertion with a required basis, appended to dream-grades.jsonl; no score is invented",
    },
    Route {
        method: "GET",
        path: "/api/v1/dream/grades",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "dream grading: the log folded on read, last record per candidate, history kept",
    },
    Route {
        method: "POST",
        path: "/api/v1/lifeos/charge",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B6 landed: the operator's own capacity report, per day",
    },
    Route {
        method: "GET",
        path: "/api/v1/lifeos/today",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B6 landed: doable vs deferred by declared cost, not a single bar",
    },
    Route {
        method: "POST",
        path: "/api/v1/lifeos/goal",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B6 landed: the same goal store; an asserted progress names its author",
    },
    Route {
        method: "POST",
        path: "/api/v1/chat",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B7 landed: the model is a mouth; no provider means 503 with the reason",
    },
    Route {
        method: "GET",
        path: "/api/v1/providers",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "B7 landed: reports the one resolver this tree has, not a second table",
    },
    Route {
        method: "POST",
        path: "/api/v1/wiki/search",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "parity: BM25 over the scan root, derived per request so it cannot go stale",
    },
    Route {
        method: "POST",
        path: "/api/v1/wiki/index",
        public: false,
        tier: Tier::Now,
        plan: B,
        reason: "parity: reports what would be searched; there is no index to persist",
    },
    Route {
        method: "GET",
        path: "/api/v1/stats",
        public: false,
        tier: Tier::Now,
        plan: "",
        reason: "our counts (catalogue, axis, embedder, route coverage) — never \
                 the retired engine's graph numbers",
    },
    Route {
        method: "POST",
        path: "/api/v1/discover",
        public: false,
        tier: Tier::Now,
        plan: "",
        reason: "walks only the --scan-root tree; every other path is refused 403",
    },
    Route {
        method: "POST",
        path: "/api/v1/observe",
        public: false,
        tier: Tier::Now,
        plan: "",
        reason: "the MCP `physis.observe` verb over HTTP: scans only the --scan-root \
                 tree into its store, reports which store it used",
    },
    Route {
        method: "POST",
        path: "/api/v1/context",
        public: false,
        tier: Tier::Now,
        plan: "",
        reason: "the MCP `physis.context` verb over HTTP: a bounded packet for one \
                 id from a world that already exists, with sections named as omitted \
                 rather than dropped",
    },
    Route {
        method: "POST",
        path: "/api/v1/act",
        public: false,
        tier: Tier::Now,
        plan: "",
        reason: "the MCP `physis.act` verbs over HTTP: preview unless `apply` is true, \
                 re-preview at apply time, refuse when the world moved; typed ops only, \
                 no shell",
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn no_duplicate_route_and_no_route_without_a_reason() {
        let mut seen = HashSet::new();
        for r in ROUTES {
            assert!(
                seen.insert((r.method, r.path)),
                "duplicate route {} {}",
                r.method,
                r.path
            );
            assert!(!r.reason.is_empty(), "{} has no reason", r.path);
            if r.tier != Tier::Now {
                assert!(
                    r.plan.starts_with("docs/plans/"),
                    "{} is not available and names no plan",
                    r.path
                );
            }
        }
    }

    #[test]
    fn the_table_covers_every_path_the_client_calls() {
        // Measured from praxis_webapp/src/lib/physisProClient.ts on 2026-11-10.
        // This list is the client, not our ambition: a path added there and not
        // here is a route the surface will 404.
        let client = [
            "/health",
            "/api/v1/embedder",
            "/api/v1/classify",
            "/api/v1/coherence/register",
            "/api/v1/coherence/nodes",
            "/api/v1/coherence/nodes/all",
            "/api/v1/coherence/snapshot",
            "/api/v1/holarchy/edge",
            "/api/v1/holarchy/snapshot",
            "/api/v1/goals",
            "/api/v1/pdca/plan",
            "/api/v1/pdca/act",
            "/api/v1/dream/generate",
            "/api/v1/lifeos/charge",
            "/api/v1/lifeos/today",
            "/api/v1/lifeos/goal",
            "/api/v1/chat",
            "/api/v1/providers",
            "/api/v1/wiki/search",
            "/api/v1/wiki/index",
            "/api/v1/stats",
            "/api/v1/discover",
            "/api/v1/semiotic/grid",
            "/api/v1/machines",
        ];
        for path in client {
            assert!(
                ROUTES.iter().any(|r| r.path == path),
                "client calls {path} but the table does not route it"
            );
        }
        // Routes the client does not call yet, listed so the count stays exact
        // instead of becoming "at least": an unlisted extra is how a path gets
        // routed twice or a placeholder slips in.
        // `/machines/{name}` is a param route resolved outside the table, the two
        // dream-grading paths are read-only folds, and observe/context/act are
        // the MCP world verbs given an HTTP face (2026-12-01).
        for path in [
            "/api/v1/dream/grade",
            "/api/v1/dream/grades",
            "/api/v1/observe",
            "/api/v1/context",
            "/api/v1/act",
        ] {
            assert!(
                ROUTES.iter().any(|r| r.path == path),
                "extra route {path} is no longer in the table"
            );
        }
        assert_eq!(
            ROUTES.len(),
            client.len() + 6,
            "unlisted route: the extras are /machines/{{name}} (param route), the two \
             grading paths, and observe/context/act"
        );
    }
}
