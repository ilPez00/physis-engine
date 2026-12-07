//! Candidate futures, over the goal board.
//!
//! `crates/physis-dream` recombines goals; this module is the surface. Two
//! decisions worth stating:
//!
//! - **A board with nothing on it answers `200` with no dreams and a reason.**
//!   The praxis caller tolerates an empty list, and an empty list plus
//!   `reason: "no goals to recombine"` is a truthful answer. A `500` here would
//!   read as "the engine is broken" when the engine is fine and the board is
//!   empty.
//! - **The seed defaults to the board, not the clock.** Same board, same dreams:
//!   that is what makes a dream reproducible and therefore arguable. A caller
//!   who wants another angle passes `seed`.
//!
//! Without `force`, a board with goals waiting in the plan suppresses dreaming:
//! the useful thing at that moment is a cycle, not a hypothetical. That is the
//! meaning `prioritise_action` had in the retired engine, kept because it is the
//! difference between a toy and a prompt.

use std::path::Path;

use crate::log::{append_at, for_tenant_in, read_at_checked, tenant_of, with_tenant};
use crate::{err, Response};
use serde_json::json;

const GOALS: &str = "goals.jsonl";
/// Append-only grade log. Same convention as `coherence.jsonl`/`goals.jsonl`:
/// folded on read, no second store. Operator assertions are not reconstructible
/// from candidates: deleting this log loses their grades and audit history.
const GRADES: &str = "dream-grades.jsonl";

/// Fold grade observations to the *last* record per dream id. A later record
/// supersedes for display; the earlier lines stay in the log as history.
fn fold_grades(
    obs: &[physis_kernel::Observation],
) -> (std::collections::BTreeMap<String, serde_json::Value>, usize) {
    let mut out: std::collections::BTreeMap<String, serde_json::Value> = Default::default();
    let mut invalid = 0;
    for o in obs {
        if o.source.0 != "dream" {
            invalid += 1;
            continue;
        }
        let Some(id) = o.subject.strip_prefix("grade:") else {
            invalid += 1;
            continue;
        };
        let Some(score) = o
            .get("score")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|s| (0.0..=1.0).contains(s))
        else {
            invalid += 1;
            continue;
        };
        let record = match physis_dream::grade_record(
            id,
            score as f32,
            o.get("grader").unwrap_or(""),
            o.get("basis").unwrap_or(""),
            &o.at.to_rfc3339(),
        ) {
            Ok(record) => record,
            Err(_) => {
                invalid += 1;
                continue;
            }
        };
        // Three decimals: an f32 round-trip prints 0.800000011920929, which is
        // noise dressed as precision on an assertion a person made.
        let score = (score * 1000.0).round() / 1000.0;
        out.insert(
            record.dream_id.clone(),
            json!({
                "dream_id": record.dream_id,
                "score": score,
                "grader": record.grader,
                "basis": record.basis,
                "graded_at": record.graded_at,
                "seq": o.seq,
            }),
        );
    }
    (out, invalid)
}

fn read_grades(
    base: Option<&Path>,
    tenant: &str,
) -> Result<(std::collections::BTreeMap<String, serde_json::Value>, usize), String> {
    let (mut obs, skipped) = read_at_checked(base, GRADES)?;
    obs.retain(|o| tenant_of(o) == tenant);
    let (folded, invalid) = fold_grades(&obs);
    Ok((folded, skipped + invalid))
}

/// `POST /api/v1/dream/generate` — `{count?, force?, seed?}`.
pub fn generate(base: Option<&Path>, body: Option<&str>, tenant: &str) -> Response {
    let body: serde_json::Value = match body.map(serde_json::from_str) {
        Some(Ok(v)) => v,
        Some(Err(e)) => return err(400, format!("invalid json body: {e}")),
        None => json!({}),
    };
    let count = body
        .get("count")
        .and_then(|v| v.as_u64())
        .unwrap_or(5)
        .min(50) as usize;
    let force = body.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    let (folded, skipped_lines) = match read_grades(base, tenant) {
        Ok(grades) => grades,
        Err(e) => return err(503, e),
    };

    let (obs, _) = for_tenant_in(base, GOALS, tenant);
    let (board, _) = physis_goals::fold(&obs);

    if board.goals.is_empty() {
        return Response::json(
            200,
            json!({
                "dreams": [],
                "count": 0,
                "active": false,
                "skipped_lines": skipped_lines,
                "reason": "no goals to recombine: a dream without a basis would be an invention",
                "tenant": tenant,
            }),
        );
    }

    let plan = board.plan(0.8, 3);
    if !force && !plan.planned.is_empty() {
        return Response::json(
            200,
            json!({
                "dreams": [],
                "count": 0,
                "active": true,
                "skipped_lines": skipped_lines,
                "reason": format!(
                    "{} goal(s) are waiting on a cycle; pass force=true to dream anyway",
                    plan.planned.len()
                ),
                "tenant": tenant,
            }),
        );
    }

    let basis: Vec<physis_dream::Basis> = board
        .goals
        .values()
        .map(|g| physis_dream::Basis {
            id: g.id.clone(),
            prompt: g.prompt.clone(),
            cell: g.target_cell.clone(),
            progress: g.progress(),
        })
        .collect();

    // Deterministic default: the board itself. Two calls on an unchanged board
    // answer the same dreams, which is the property that makes them reviewable.
    let seed = body
        .get("seed")
        .and_then(|v| v.as_u64())
        .unwrap_or_else(|| {
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in &basis {
                for byte in b.id.as_bytes() {
                    h ^= *byte as u64;
                    h = h.wrapping_mul(0x1000_0000_01b3);
                }
            }
            h
        });

    match physis_dream::dream(&basis, count, seed) {
        Ok(dreams) => {
            // Graded state is visible here without a second store: the grade log
            // is folded on read, exactly as the goals board is.
            Response::json(
                200,
                json!({
                    // The grade is an operator assertion, so it is serialized from
                    // f64: printing an f32 round-trip (0.4000000059604645) reads as
                    // precision that was never claimed.
                    "dreams": dreams
                        .iter()
                        .map(|d| {
                            let mut v = json!(d);
                            if let Some(g) = folded.get(&d.id) {
                                v["grade"] = g["score"].clone();
                            }
                            v
                        })
                        .collect::<Vec<_>>(),
                    "count": dreams.len(),
                    "skipped_lines": skipped_lines,
                    "active": true,
                    "seed": seed,
                    "basis": basis.len(),
                    "tenant": tenant,
                    // Said out loud because the name "dream" invites the opposite
                    // reading: these are candidates to review, not predictions.
                    "note": "candidates recombined from the board; each is labelled with the move it proposes",
                }),
            )
        }
        Err(refusal) => err(400, refusal.to_string()),
    }
}

/// `POST /api/v1/dream/grade` — `{dream_id, score, grader, basis}`.
///
/// The grade is an operator assertion, stored append-only with the moment it
/// was made. Nothing here scores a candidate on its own: a missing basis, an
/// empty grader or a score outside `[0, 1]` is refused with the reason.
/// `grader` is the caller's attribution label, not verified identity. An id is
/// matched exactly on regeneration; accepting it does not certify existence.
pub fn grade(base: Option<&Path>, body: Option<&str>, tenant: &str) -> Response {
    let body: serde_json::Value = match body.map(serde_json::from_str) {
        Some(Ok(v)) => v,
        Some(Err(e)) => return err(400, format!("invalid json body: {e}")),
        None => return err(400, "a grade needs a JSON body"),
    };
    let dream_id = body.get("dream_id").and_then(|v| v.as_str()).unwrap_or("");
    let score = match body.get("score").and_then(|v| v.as_f64()) {
        Some(s) if (0.0..=1.0).contains(&s) => s as f32,
        Some(s) => return err(400, format!("grade {s} is outside [0, 1]")),
        None => return err(400, "a grade needs a numeric `score`"),
    };
    let grader = body.get("grader").and_then(|v| v.as_str()).unwrap_or("");
    let basis = body.get("basis").and_then(|v| v.as_str()).unwrap_or("");

    // The log's own clock is the grade's time: one source of truth, and the
    // record is dated when it is written, not when the caller says it was.
    let obs = physis_kernel::Observation::new("dream", format!("grade:{}", dream_id.trim()))
        .with_body(basis.trim())
        .prop("score", format!("{score}"))
        .prop("grader", grader.trim())
        .prop("basis", basis.trim())
        .by("operator");
    let graded_at = obs.at.to_rfc3339();
    let record = match physis_dream::grade_record(dream_id, score, grader, basis, &graded_at) {
        Ok(r) => r,
        Err(refusal) => return err(400, refusal),
    };
    if let Err(e) = append_at(base, GRADES, &with_tenant(obs, tenant)) {
        return err(503, e);
    }
    Response::json(
        200,
        json!({
            "grade": {
                "dream_id": record.dream_id,
                "score": ((record.score as f64) * 1000.0).round() / 1000.0,
                "grader": record.grader,
                "basis": record.basis,
                "graded_at": record.graded_at,
            },
            "tenant": tenant,
            "source": GRADES,
        }),
    )
}

/// `GET /api/v1/dream/grades` — `dream_id?`, `limit?`. Read-only fold.
/// `skipped_lines` includes file-wide unparsable rows (their tenant is unknown)
/// plus this tenant's invalid grade records. It is not a per-tenant total.
pub fn grades(base: Option<&Path>, query: &str, tenant: &str) -> Response {
    let want = crate::query_param(query, "dream_id");
    let limit = crate::query_param(query, "limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(500)
        .min(10_000);
    let (folded, skipped) = match read_grades(base, tenant) {
        Ok(grades) => grades,
        Err(e) => return err(503, e),
    };
    let rows: Vec<serde_json::Value> = folded
        .into_values()
        .filter(|g| match &want {
            Some(id) => g.get("dream_id").and_then(|v| v.as_str()) == Some(id.as_str()),
            None => true,
        })
        .take(limit)
        .collect();
    Response::json(
        200,
        json!({
            "grades": rows,
            "count": rows.len(),
            "source": GRADES,
            "skipped_lines": skipped,
            "tenant": tenant,
            "note": "last record per dream id; earlier grades remain in the log",
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn base() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    fn body(v: serde_json::Value) -> String {
        v.to_string()
    }

    fn json(r: &Response) -> serde_json::Value {
        serde_json::from_str(&r.body).expect("response body is JSON")
    }

    /// A board with one goal, so generate() has something to recombine.
    fn seed_board(dir: &Path, tenant: &str) {
        let obs = physis_goals::goal_observation("g1", "ship the thing", "ops×build")
            .expect("a goal observation");
        append_at(Some(dir), GOALS, &with_tenant(obs, tenant)).expect("append the goal");
    }

    #[test]
    fn a_grade_needs_a_named_basis() {
        let dir = base();
        let r = grade(
            Some(dir.path()),
            Some(&body(
                json!({"dream_id": "d1", "score": 0.5, "grader": "alice", "basis": "  "}),
            )),
            "t",
        );
        assert_eq!(r.status, 400);
        let b = json(&r);
        assert!(
            b["error"].as_str().unwrap_or("").contains("basis"),
            "the refusal must name the missing field: {b}"
        );
    }

    #[test]
    fn a_grade_outside_the_unit_interval_is_refused() {
        let dir = base();
        let r = grade(
            Some(dir.path()),
            Some(&body(
                json!({"dream_id": "d1", "score": 1.5, "grader": "alice", "basis": "rca budget"}),
            )),
            "t",
        );
        assert_eq!(r.status, 400);
        assert!(json(&r)["error"].as_str().unwrap_or("").contains("[0, 1]"));
    }

    #[test]
    fn an_unattributed_grade_is_refused() {
        let dir = base();
        let r = grade(
            Some(dir.path()),
            Some(&body(
                json!({"dream_id": "d1", "score": 0.5, "grader": "", "basis": "rca budget"}),
            )),
            "t",
        );
        assert_eq!(r.status, 400);
        assert!(json(&r)["error"].as_str().unwrap_or("").contains("grader"));
    }

    #[test]
    fn grades_fold_to_the_last_record_and_keep_history() {
        let dir = base();
        for score in [0.2, 0.8] {
            let r = grade(
                Some(dir.path()),
                Some(&body(
                    json!({"dream_id": "d1", "score": score, "grader": "alice", "basis": "reviewed"}),
                )),
                "t",
            );
            assert_eq!(r.status, 200, "{}", r.body);
        }
        let r = grades(Some(dir.path()), "", "t");
        assert_eq!(r.status, 200);
        let b = json(&r);
        assert_eq!(b["count"], 1, "one candidate, one current grade: {b}");
        assert_eq!(b["grades"][0]["score"], 0.8, "the later record wins: {b}");
        // The history is still on disk: both lines, one fold.
        let (all, skipped) = for_tenant_in(Some(dir.path()), GRADES, "t");
        assert_eq!(all.len(), 2, "append-only: both grades stay");
        assert_eq!(skipped, 0);
    }

    #[test]
    fn grades_read_empty_when_no_grade_was_ever_written() {
        let dir = base();
        let r = grades(Some(dir.path()), "", "t");
        assert_eq!(r.status, 200);
        let b = json(&r);
        assert_eq!(b["count"], 0);
        assert_eq!(b["grades"], json!([]));
        assert_eq!(b["source"], GRADES);
    }

    #[test]
    fn generate_shows_the_folded_grade() {
        let dir = base();
        seed_board(dir.path(), "t");
        let first = generate(
            Some(dir.path()),
            Some(&body(json!({"force": true, "count": 1}))),
            "t",
        );
        assert_eq!(first.status, 200, "{}", first.body);
        let dream_id = json(&first)["dreams"][0]["id"]
            .as_str()
            .expect("a candidate id")
            .to_string();

        let r = grade(
            Some(dir.path()),
            Some(&body(
                json!({"dream_id": dream_id, "score": 0.4, "grader": "alice", "basis": "worth one cycle"}),
            )),
            "t",
        );
        assert_eq!(r.status, 200, "{}", r.body);

        let again = generate(
            Some(dir.path()),
            Some(&body(json!({"force": true, "count": 1}))),
            "t",
        );
        let b = json(&again);
        assert_eq!(
            b["dreams"][0]["grade"], 0.4,
            "generate joins the folded grade: {b}"
        );
    }
}
