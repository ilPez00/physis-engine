//! Candidate futures from goals — deterministic, seeded, and labelled as
//! candidates.
//!
//! Nothing here predicts anything. A dream is a **recombination** of what the
//! board already holds: one goal, one way it could move, one line describing the
//! move. The engine's whole claim is that it does not invent facts, so a module
//! called "dream" has to be the least mystical thing in the tree — and it is:
//! same seed and same board give the same dreams, byte for byte.
//!
//! Three consequences, each a rule:
//!
//! - **No goals, no dreams.** A generator with an empty board that returned a
//!   plausible future would be inventing the very thing this engine refuses to
//!   invent. It reports that it had nothing to recombine.
//! - **The seed is an argument.** Wall-clock seeds make a dream impossible to
//!   reproduce, and an irreproducible dream cannot be argued with.
//! - **A dream is not progress.** It never writes a cycle, never moves a goal,
//!   and never appears in a plan. It is a question the operator may answer.
//!
//! ## What it refuses
//!
//! | refusal | when |
//! |---|---|
//! | [`Refusal::NoGoals`] | the board is empty — there is nothing to recombine |
//! | [`Refusal::ZeroCount`] | `count == 0` — a request to dream nothing |

/// What a dream is built from: one goal, as the board already describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Basis {
    pub id: String,
    pub prompt: String,
    /// Domain×mode, when the goal was classified. Empty is "not classified".
    pub cell: String,
    /// Last measured progress, or `None` when nobody measured it.
    pub progress: Option<f32>,
}

/// One candidate future.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Dream {
    /// Stable for `(seed, basis set, index)`: the same run twice is the same id.
    pub id: String,
    /// One line the caller can show. This is what praxis reads.
    pub source: String,
    /// The goal the candidate is about.
    pub goal_id: String,
    /// The move: one of [`MOVES`].
    pub movement: &'static str,
    /// How the dream was made, so it can be reproduced.
    pub seed: u64,
    /// `None` until an operator says otherwise. Never a model's opinion.
    pub grade: Option<f32>,
}

/// The only moves this module knows. A fixed vocabulary is the difference
/// between recombining what is there and making something up.
pub const MOVES: [&str; 4] = [
    "one cycle on the smallest next step",
    "swap the method, keep the goal",
    "split it into two smaller goals",
    "stop it and spend the charge elsewhere",
];

/// Why no dream was produced. Reported, never an empty list that could be read
/// as "the future is empty".
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "refused", rename_all = "snake_case")]
pub enum Refusal {
    NoGoals,
    ZeroCount,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NoGoals => write!(
                f,
                "no goals to recombine: a dream without a basis would be an invention"
            ),
            Refusal::ZeroCount => write!(f, "count is 0: nothing was asked for"),
        }
    }
}

/// Deterministic hash: FNV-1a. Not for security, only for "same input, same
/// dream" across runs and toolchains — a `DefaultHasher` would make dreams
/// irreproducible between Rust versions.
fn hash(seed: u64, text: &str) -> u64 {
    let mut h = seed ^ 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

/// Generate up to `count` candidates from `basis`.
///
/// Each dream picks a goal and a move by hashing `seed` with the goal id, so the
/// same board and seed always produce the same list, and changing one goal
/// changes only the dreams about it.
pub fn dream(basis: &[Basis], count: usize, seed: u64) -> Result<Vec<Dream>, Refusal> {
    if basis.is_empty() {
        return Err(Refusal::NoGoals);
    }
    if count == 0 {
        return Err(Refusal::ZeroCount);
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let b = &basis[i % basis.len()];
        let h = hash(seed.wrapping_add(i as u64), &b.id);
        let movement = MOVES[(h % MOVES.len() as u64) as usize];
        let id = format!("dream:{:016x}", hash(seed, &format!("{}#{i}", b.id)));
        let where_it_stands = match b.progress {
            Some(p) => format!("{:.0}% now", p * 100.0),
            None => "unmeasured".to_string(),
        };
        let cell = if b.cell.is_empty() {
            String::new()
        } else {
            format!(" [{}]", b.cell)
        };
        out.push(Dream {
            id,
            source: format!("{} — {}{} ({})", b.prompt, movement, cell, where_it_stands),
            goal_id: b.id.clone(),
            movement,
            seed,
            grade: None,
        });
    }
    Ok(out)
}

/// One grading assertion about one candidate, as it is stored.
///
/// A grade is a *record*, not a field on a dream: the log is append-only, so a
/// later record supersedes the earlier one for display while the history
/// remains readable. `basis` is required because a number without a named
/// reason is a score without a claim behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct GradeRecord {
    pub dream_id: String,
    pub score: f32,
    pub grader: String,
    pub basis: String,
    pub graded_at: String,
}

/// Validate and build a grade record. Refuses rather than filling anything in:
/// no default score, no "anonymous" grader, no empty basis.
pub fn grade_record(
    dream_id: &str,
    score: f32,
    grader: &str,
    basis: &str,
    graded_at: &str,
) -> Result<GradeRecord, String> {
    let dream_id = dream_id.trim();
    if dream_id.is_empty() {
        return Err("a grade needs a non-empty `dream_id`".to_string());
    }
    let grader = grader.trim();
    if grader.is_empty() {
        return Err(
            "a grade needs a non-empty `grader`: an unattributed number is not a grade".to_string(),
        );
    }
    let basis = basis.trim();
    if basis.is_empty() {
        return Err(
            "a grade needs a non-empty `basis`: a number without a named reason is refused"
                .to_string(),
        );
    }
    let graded_at = graded_at.trim();
    if graded_at.is_empty() {
        return Err("a grade needs a `graded_at` timestamp".to_string());
    }
    if !(0.0..=1.0).contains(&score) {
        return Err(format!("grade {score} is outside [0, 1]"));
    }
    Ok(GradeRecord {
        dream_id: dream_id.to_string(),
        score,
        grader: grader.to_string(),
        basis: basis.to_string(),
        graded_at: graded_at.to_string(),
    })
}

/// Grade a dream. The grader is a person; this only refuses a number that is
/// not a grade.
pub fn grade(dream: &mut Dream, score: f32) -> Result<(), String> {
    if !(0.0..=1.0).contains(&score) {
        return Err(format!("grade {score} is outside [0, 1]"));
    }
    dream.grade = Some(score);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grade is a claim with a named reason behind it. Each refusal below is
    /// a way of writing a number that nobody can audit.
    #[test]
    fn a_grade_record_refuses_a_score_without_a_basis() {
        let e = grade_record("d1", 0.5, "alice", "   ", "2026-11-12T00:00:00Z")
            .expect_err("an empty basis is not a basis");
        assert!(e.contains("basis"), "{e}");
    }

    #[test]
    fn a_grade_record_refuses_an_unattributed_number() {
        let e = grade_record("d1", 0.5, "", "reviewed", "2026-11-12T00:00:00Z")
            .expect_err("an empty grader is not a grader");
        assert!(e.contains("grader"), "{e}");
    }

    #[test]
    fn a_grade_record_refuses_a_score_outside_the_unit_interval() {
        assert!(grade_record("d1", -0.1, "alice", "reviewed", "t").is_err());
        assert!(grade_record("d1", 1.1, "alice", "reviewed", "t").is_err());
        assert!(grade_record("d1", 1.0, "alice", "reviewed", "t").is_ok());
    }

    #[test]
    fn a_grade_record_keeps_the_fields_it_was_given() {
        let r = grade_record("  d1  ", 0.25, " alice ", " reviewed the rca ", "t")
            .expect("a valid record");
        assert_eq!(r.dream_id, "d1");
        assert_eq!(r.grader, "alice");
        assert_eq!(r.basis, "reviewed the rca");
        assert_eq!(r.score, 0.25);
    }

    fn basis(id: &str, prompt: &str, cell: &str, progress: Option<f32>) -> Basis {
        Basis {
            id: id.into(),
            prompt: prompt.into(),
            cell: cell.into(),
            progress,
        }
    }

    fn board() -> Vec<Basis> {
        vec![
            basis("goal:a", "ship the release", "FABRICATE×GUIDE", Some(0.4)),
            basis("goal:b", "write the notes", "", None),
        ]
    }

    #[test]
    fn the_same_seed_and_board_give_the_same_dreams() {
        let a = dream(&board(), 5, 42).expect("dreams");
        let b = dream(&board(), 5, 42).expect("dreams");
        assert_eq!(a, b);
        // A different seed moves them: a seed that did not matter would be a
        // decoration, not a parameter.
        let c = dream(&board(), 5, 43).expect("dreams");
        assert_ne!(a, c);
    }

    #[test]
    fn an_empty_board_refuses_instead_of_inventing_a_future() {
        assert_eq!(dream(&[], 5, 1), Err(Refusal::NoGoals));
    }

    #[test]
    fn asking_for_none_is_refused_rather_than_answered_with_one() {
        assert_eq!(dream(&board(), 0, 1), Err(Refusal::ZeroCount));
    }

    #[test]
    fn every_dream_names_a_real_goal_and_a_move_from_the_fixed_vocabulary() {
        for d in dream(&board(), 9, 7).expect("dreams") {
            assert!(
                board().iter().any(|b| b.id == d.goal_id),
                "unknown goal {}",
                d.goal_id
            );
            assert!(MOVES.contains(&d.movement), "{}", d.movement);
            assert!(d.source.starts_with(if d.goal_id == "goal:a" {
                "ship the release"
            } else {
                "write the notes"
            }));
        }
    }

    #[test]
    fn an_unmeasured_goal_says_unmeasured_rather_than_zero_percent() {
        let dreams = dream(&[basis("goal:b", "write the notes", "", None)], 1, 1).expect("dreams");
        assert!(
            dreams[0].source.contains("unmeasured"),
            "{}",
            dreams[0].source
        );
        assert!(!dreams[0].source.contains("0% now"));
    }

    #[test]
    fn a_dream_carries_no_grade_until_a_person_gives_one() {
        let mut dreams = dream(&board(), 1, 1).expect("dreams");
        assert!(dreams[0].grade.is_none());
        grade(&mut dreams[0], 0.7).expect("graded");
        assert_eq!(dreams[0].grade, Some(0.7));
        assert!(grade(&mut dreams[0], 1.5).is_err());
    }

    #[test]
    fn changing_one_goal_changes_only_the_dreams_about_it() {
        let a = dream(&board(), 4, 9).expect("dreams");
        let mut changed = board();
        changed[1].prompt = "write the notes twice".into();
        let b = dream(&changed, 4, 9).expect("dreams");
        for (x, y) in a.iter().zip(b.iter()) {
            if x.goal_id == "goal:a" {
                assert_eq!(x.id, y.id, "dreams about goal:a must not move");
            }
        }
    }
}
