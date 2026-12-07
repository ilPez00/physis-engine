//! Domain reducers — one per modality.
//!
//! The concept, taken from the retired physis-pro machines and rewritten for
//! this tree: a machine does **not** observe raw data. It *perceives* a
//! modality, *reduces* it to primitives (the smallest unit that can be
//! elaborated on), rejects the noise that cannot be one, and *elaborates* by
//! composing primitives into relations and surfacing the ones that will break.
//!
//! Every reducer here is pure: it takes plain data and returns plain data. No
//! store, no model, no IO. The only engine touch is [`primitive`], which turns
//! a reduced primitive into a kernel [`Observation`] so it reaches the log.
//!
//! A primitive carries a [`Coherence`]: `+1` when the form holds, `0` when it is
//! inert but necessary, `−1` when it is the noise the machine rejected. That
//! three-valued verdict is the whole scoring model — there is no fourth.
//!
//! | module | perceives | primitive |
//! |---|---|---|
//! | [`chronos`] | timestamped events | a rhythm (label + period) |
//! | [`topos`] | waypoints | a place (clustered visits) |
//! | [`soma`] | training sessions | effort / recovery / overreaching |
//! | [`kinesis`] | sampled points | a motion gestalt |
//! | [`chroma`] | colours | a hue relation |
//! | [`krisis`] | pairwise choices | a preference (partial order) |
//! | [`pathos`] | affective episodes | an affect pattern |
//! | [`polis`] | directed interactions | a tie with reciprocity |
//! | [`plutos`] | transactions | a recurring value flow |
//! | [`erosp`] / [`erosa`] | directed reaches | a longing / a conquest |
//! | [`harmony`] | pitches | an interval motif |
//! | [`euclid`] | closed forms | a geometric primitive |
//! | [`empedocles`] | telemetry | an element reading |
//! | [`elenchus`] | statements | claim standing |
//! | [`lex`] | clauses | obligation / right / condition |
//! | [`techne`] | scanned files | a capability |
//! | [`oee`] | a shift | Availability × Performance × Quality |
//! | [`semiotic_grid`] | ontology entries | a domain×mode cell |
//!
//! Two modules are not reducers but read the same way: [`planner`] compares two
//! classifications of one corpus (what a candidate ontology would gain and
//! lose), and [`review_desk`] turns a batch of documents into the exception
//! rows a human has to look at. Both are pure and neither touches a store.
//!
//! A machine is only as good as its refusals: `euclid` refuses the circle,
//! `harmony` refuses the inharmonic, `krisis` refuses the intransitive cycle.
//! A reducer that accepted everything would report a world made of noise.

use physis_kernel::Observation;

pub mod chroma;
pub mod chronos;
pub mod dispatch;
pub mod elenchus;
pub mod empedocles;
pub mod erosa;
pub mod erosp;
pub mod euclid;
pub mod harmony;
pub mod kinesis;
pub mod krisis;
pub mod lex;
pub mod oee;
pub mod pathos;
pub mod planner;
pub mod plutos;
pub mod polis;
pub mod review_desk;
pub mod semiotic_grid;
pub mod soma;
pub mod techne;
pub mod topos;

/// How a primitive sits in the world: coherent (`1`), inert (`0`), incoherent
/// (`−1`). Any other value is a bug in the reducer, not a finer verdict.
pub type Coherence = i8;

/// The only engine touch a machine has: a reduced primitive becomes an
/// observation, addressed as `<kind>:<id>` with the source `machine:<name>`.
pub fn primitive(
    machine: &str,
    kind: &str,
    id: &str,
    coherence: Coherence,
    body: impl Into<String>,
) -> Observation {
    Observation::new(format!("machine:{machine}"), format!("{kind}:{id}"))
        .with_body(body)
        .by(format!("machine:{machine}"))
        .prop("machine", machine)
        .prop("kind", kind)
        .prop("coherence", coherence.to_string())
}

/// Mean of per-primitive coherence, in `[-1, 1]`. `0.0` for an empty set: a
/// machine that perceived nothing has nothing to say, not a perfect score.
pub fn mean_coherence(scores: impl IntoIterator<Item = Coherence>) -> f32 {
    let (sum, n) = scores
        .into_iter()
        .fold((0i32, 0u32), |(s, n), c| (s + c as i32, n + 1));
    if n == 0 {
        0.0
    } else {
        sum as f32 / n as f32
    }
}

/// One machine's entry in the dispatch table.
pub struct Machine {
    pub name: &'static str,
    /// What it perceives.
    pub perceives: &'static str,
    /// The smallest unit it can elaborate on.
    pub primitive: &'static str,
    /// The noise it refuses, stated out loud. `None` means every input is an
    /// episode and the verdict carries the difference instead.
    pub refuses: Option<&'static str>,
}

/// The machines this crate dispatches. A name absent here has no reducer, and a
/// caller should say so rather than run the wrong one.
pub const CATALOG: &[Machine] = &[
    Machine {
        name: "chronos",
        perceives: "timestamped events",
        primitive: "a rhythm",
        refuses: Some("the event that does not recur"),
    },
    Machine {
        name: "topos",
        perceives: "waypoints",
        primitive: "a place",
        refuses: Some("the one-off coordinate"),
    },
    Machine {
        name: "soma",
        perceives: "training sessions",
        primitive: "effort / recovery / overreaching",
        refuses: None,
    },
    Machine {
        name: "kinesis",
        perceives: "sampled points",
        primitive: "a motion gestalt",
        refuses: Some("sub-threshold jitter"),
    },
    Machine {
        name: "chroma",
        perceives: "colours",
        primitive: "a hue relation",
        refuses: Some("the muddy near-grey"),
    },
    Machine {
        name: "krisis",
        perceives: "pairwise choices",
        primitive: "a preference",
        refuses: Some("the intransitive cycle"),
    },
    Machine {
        name: "pathos",
        perceives: "affective episodes",
        primitive: "an affect pattern",
        refuses: Some("the flat episode"),
    },
    Machine {
        name: "polis",
        perceives: "directed interactions",
        primitive: "a tie with reciprocity",
        refuses: None,
    },
    Machine {
        name: "plutos",
        perceives: "transactions",
        primitive: "a recurring value flow",
        refuses: Some("the one-off spend"),
    },
    Machine {
        name: "erosp",
        perceives: "directed reaches",
        primitive: "a longing",
        refuses: Some("the sated relation"),
    },
    Machine {
        name: "erosa",
        perceives: "directed reaches",
        primitive: "a conquest",
        refuses: Some("loveless strife, strifeless love"),
    },
    Machine {
        name: "harmony",
        perceives: "pitches",
        primitive: "an interval motif",
        refuses: Some("the interval that never repeats"),
    },
    Machine {
        name: "euclid",
        perceives: "closed forms",
        primitive: "a geometric primitive",
        refuses: Some("the circle"),
    },
    Machine {
        name: "empedocles",
        perceives: "telemetry",
        primitive: "a reading in one of four elements",
        refuses: None,
    },
    Machine {
        name: "elenchus",
        perceives: "statements",
        primitive: "claim standing",
        refuses: None,
    },
    Machine {
        name: "lex",
        perceives: "clauses",
        primitive: "obligation / right / condition",
        refuses: Some("the dangling condition"),
    },
    Machine {
        name: "techne",
        perceives: "scanned files",
        primitive: "a capability",
        refuses: Some("the bare file"),
    },
    Machine {
        name: "oee",
        perceives: "a shift",
        primitive: "Availability × Performance × Quality",
        refuses: Some("the planned stop"),
    },
    Machine {
        name: "semiotic_grid",
        perceives: "classified records",
        primitive: "a domain×mode cell",
        refuses: Some("a cell off the active axis"),
    },
];

/// Look a machine up by name. `None` means "no such machine", which a dispatch
/// surface must report instead of substituting a neighbour.
pub fn catalog(name: &str) -> Option<&'static Machine> {
    CATALOG.iter().find(|m| m.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_primitive_observation_is_addressed_and_scored() {
        let o = primitive("soma", "session", "day3", -1, "lift: Overreaching");
        assert_eq!(o.subject, "session:day3");
        assert_eq!(o.source.0, "machine:soma");
        assert_eq!(o.get("coherence"), Some("-1"));
        assert_eq!(o.produced_by.as_deref(), Some("machine:soma"));
    }

    #[test]
    fn an_empty_machine_scores_zero_not_one() {
        assert_eq!(mean_coherence([]), 0.0);
        assert_eq!(mean_coherence([1, -1]), 0.0);
        assert_eq!(mean_coherence([1, 1, -1]), 1.0 / 3.0);
    }

    #[test]
    fn the_catalog_names_each_machine_once_and_refuses_unknown_ones() {
        let mut names: Vec<&str> = CATALOG.iter().map(|m| m.name).collect();
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total, "duplicate machine in the catalog");
        assert_eq!(
            catalog("euclid").map(|m| m.primitive),
            Some("a geometric primitive")
        );
        assert!(
            catalog("apodeixis").is_none(),
            "Lean verification is not a reducer"
        );
    }
}
