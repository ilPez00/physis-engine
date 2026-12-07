//! Goals and the PDCA plan, over the goal log.
//!
//! The board is a fold over `<data-dir>/goals.jsonl` (`crate::log`), the same
//! shape the belief graph uses. What is *here* is the surface: ingest a prompt,
//! report what needs attention, and record an attempt.
//!
//! The one decision worth stating out loud is how `progress` is produced. It is
//! **not** invented and it is not a model's opinion of the text. When a caller
//! supplies evidence, progress is `cosine(embed(evidence), embed(goal))` and the
//! cycle records `measured_by: "cosine:evidence-goal"`. When no evidence is
//! supplied, the cycle is recorded with **no** progress, and the plan reports
//! that goal as *unmeasured* rather than as `0 %`. A bar at zero for work nobody
//! checked is a lie with a nice colour.

use std::path::Path;

use crate::log::{append_at, for_tenant_in, with_tenant};
use crate::{embed_text, engine_cell, err, query_param, Response};
use serde_json::json;

const LOG: &str = "goals.jsonl";

/// Three decimals: enough for a policy number, short enough to read.
fn round3(v: f32) -> f64 {
    ((v as f64) * 1000.0).round() / 1000.0
}

/// `POST /api/v1/goals` — ingest a prompt as a goal.
///
/// Returns `{goal: {id, prompt, target_cell, progress: null, cycles: 0}}`: the
/// client reads `data.goal.id` and nothing else, but a fresh goal has no
/// measured progress and saying so is the point.
pub fn register(base: Option<&Path>, body: Option<&str>, tenant: &str) -> Response {
    let body: serde_json::Value = match body.map(serde_json::from_str) {
        Some(Ok(v)) => v,
        Some(Err(e)) => return err(400, format!("invalid json body: {e}")),
        None => json!({}),
    };
    let prompt = body
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if prompt.is_empty() {
        return err(400, "a goal needs a non-empty `prompt`");
    }
    let id = physis_goals::goal_id(prompt);
    // The cell is what the goal is *for*; without a classifier it stays empty,
    // which reads as "not classified" and never as "no domain".
    let target_cell = engine_cell(prompt)
        .map(|c| format!("{}×{}", c.domain, c.mode))
        .unwrap_or_default();

    match physis_goals::goal_observation(&id, prompt, &target_cell) {
        Ok(obs) => {
            if let Err(e) = append_at(base, LOG, &with_tenant(obs, tenant)) {
                return err(503, e);
            }
            Response::json(
                200,
                json!({
                    "goal": {
                        "id": id,
                        "prompt": prompt,
                        "target_cell": target_cell,
                        "progress": serde_json::Value::Null,
                        "cycles": 0,
                    },
                    "tenant": tenant,
                }),
            )
        }
        Err(refusal) => err(400, refusal.to_string()),
    }
}

/// `GET /api/v1/pdca/plan` — what needs attention, and what nobody measured.
pub fn plan(base: Option<&Path>, query: &str, tenant: &str) -> Response {
    let threshold = query_param(query, "threshold")
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(0.8)
        .clamp(0.0, 1.0);
    let window = query_param(query, "window")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(3)
        .clamp(2, 50);

    let (obs, skipped) = for_tenant_in(base, LOG, tenant);
    let (board, refusals) = physis_goals::fold(&obs);
    let plan = board.plan(threshold, window);
    let mut value = serde_json::to_value(&plan).unwrap_or_else(|_| json!({}));
    if let Some(obj) = value.as_object_mut() {
        // f32 through serde prints 0.800000011920929. The bar is a policy
        // number a human typed, so echo it as one.
        obj.insert(
            "threshold".into(),
            json!((threshold * 100.0).round() / 100.0),
        );
        obj.insert("goals".into(), json!(board.goals.len()));
        obj.insert(
            "refusals".into(),
            json!(refusals.iter().map(|r| r.to_string()).collect::<Vec<_>>()),
        );
        obj.insert("skipped_lines".into(), json!(skipped));
        obj.insert("tenant".into(), json!(tenant));
    }
    Response::json(200, value)
}

/// `POST /api/v1/pdca/act` — `{action, goal_id, evidence?}`.
///
/// With `evidence`, progress is measured against the goal prompt by cosine and
/// the number carries its method. Without it, the cycle is recorded and no
/// progress is claimed: an attempt with nothing to inspect is work, not evidence.
pub fn act(base: Option<&Path>, body: Option<&str>, tenant: &str) -> Response {
    let body: serde_json::Value = match body.map(serde_json::from_str) {
        Some(Ok(v)) => v,
        Some(Err(e)) => return err(400, format!("invalid json body: {e}")),
        None => json!({}),
    };
    let field = |k: &str| {
        body.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let action = field("action");
    let goal_id = field("goal_id");
    if action.is_empty() {
        return err(
            400,
            "a cycle needs an `action`: an unnamed attempt cannot be reviewed",
        );
    }
    if goal_id.is_empty() {
        return err(400, "a cycle needs a `goal_id`: registering it implicitly would make a typo look like progress");
    }

    let (obs, _) = for_tenant_in(base, LOG, tenant);
    let (board, _) = physis_goals::fold(&obs);
    let Some(goal) = board.goals.get(&goal_id) else {
        return err(
            404,
            format!("unknown goal '{goal_id}': register it before acting on it"),
        );
    };

    let evidence = body
        .get("evidence")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|e| !e.is_empty());
    let (progress, measured_by) = match evidence {
        Some(text) => {
            let a = embed_text(text);
            let b = embed_text(&goal.prompt);
            let score = physis_projection::embed::cosine(&a, &b).clamp(0.0, 1.0);
            (Some(score), Some("cosine:evidence-goal"))
        }
        None => (None, None),
    };

    match physis_goals::cycle_observation(&goal_id, &action, evidence, progress, measured_by) {
        Ok(o) => {
            if let Err(e) = append_at(base, LOG, &with_tenant(o, tenant)) {
                return err(503, e);
            }
            Response::json(
                200,
                json!({
                    "status": "cycle_recorded",
                    "goal_id": goal_id,
                    "action": action,
                    // `null` is the answer when nothing was measured. A caller
                    // that renders it as 0 is the caller's bug, and it will be a
                    // visible one.
                    "progress": progress,
                    "measured_by": measured_by,
                }),
            )
        }
        Err(refusal) => err(400, refusal.to_string()),
    }
}

// ── lifeos: the daily face of the same board ──────────────────────────────────

/// `POST /api/v1/lifeos/charge` — `{charge: 0..1}` for today.
///
/// The charge is the operator's own report of how much capacity they have. It is
/// stored per day (latest declaration wins) because the useful question is "what
/// does today look like", not "what is my average".
pub fn charge(base: Option<&Path>, body: Option<&str>, tenant: &str) -> Response {
    let body: serde_json::Value = match body.map(serde_json::from_str) {
        Some(Ok(v)) => v,
        Some(Err(e)) => return err(400, format!("invalid json body: {e}")),
        None => json!({}),
    };
    let Some(charge) = body.get("charge").and_then(|v| v.as_f64()) else {
        return err(400, "`charge` must be a number in [0, 1]");
    };
    match physis_goals::charge_observation(charge as f32) {
        Ok(obs) => {
            if let Err(e) = append_at(base, LOG, &with_tenant(obs, tenant)) {
                return err(503, e);
            }
            // f32 through serde prints 0.30000001192092896. A charge a human
            // typed is echoed as one.
            Response::json(
                200,
                json!({ "status": "charge_recorded", "charge": round3(charge as f32) }),
            )
        }
        Err(refusal) => err(400, refusal.to_string()),
    }
}

/// `POST /api/v1/lifeos/goal` — `{id, title, progress?, charge_cost?}`.
///
/// A goal pushed from the LifeOS surface may already have a progress number. It
/// is recorded as a cycle with `measured_by: "operator:lifeos"` — the operator
/// asserted it, which is a legitimate measurement as long as it is named.
pub fn lifeos_goal(base: Option<&Path>, body: Option<&str>, tenant: &str) -> Response {
    let body: serde_json::Value = match body.map(serde_json::from_str) {
        Some(Ok(v)) => v,
        Some(Err(e)) => return err(400, format!("invalid json body: {e}")),
        None => json!({}),
    };
    let title = body
        .get("title")
        .or_else(|| body.get("prompt"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if title.is_empty() {
        return err(400, "a lifeos goal needs a `title`");
    }
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| physis_goals::goal_id(title));
    let cost = body
        .get("charge_cost")
        .and_then(|v| v.as_f64())
        .map(|c| c as f32);
    let progress = body
        .get("progress")
        .and_then(|v| v.as_f64())
        .map(|p| p as f32);

    let target_cell = engine_cell(title)
        .map(|c| format!("{}×{}", c.domain, c.mode))
        .unwrap_or_default();
    let goal_obs = match physis_goals::goal_observation_with(&id, title, &target_cell, cost) {
        Ok(o) => o,
        Err(refusal) => return err(400, refusal.to_string()),
    };
    if let Err(e) = append_at(base, LOG, &with_tenant(goal_obs, tenant)) {
        return err(503, e);
    }

    let mut recorded_progress = None;
    if let Some(p) = progress {
        match physis_goals::cycle_observation(
            &id,
            "lifeos upsert",
            None,
            Some(p),
            Some("operator:lifeos"),
        ) {
            Ok(o) => {
                if let Err(e) = append_at(base, LOG, &with_tenant(o, tenant)) {
                    return err(503, e);
                }
                recorded_progress = Some(p);
            }
            Err(refusal) => return err(400, refusal.to_string()),
        }
    }

    Response::json(
        200,
        json!({
            "goal": {
                "id": id,
                "title": title,
                "target_cell": target_cell,
                "charge_cost": cost,
                "progress": recorded_progress.map(round3),
            },
        }),
    )
}

/// `GET /api/v1/lifeos/today` — doable / deferred / unmeasured, plus what to do
/// about it and which way the operator's charge is going.
pub fn today(base: Option<&Path>, tenant: &str) -> Response {
    let (obs, skipped) = for_tenant_in(base, LOG, tenant);
    let (board, refusals) = physis_goals::fold(&obs);
    let charge = board.charges.values().next_back().copied();
    let today = board.today(charge, 0.8, 3);
    let mut value = serde_json::to_value(&today).unwrap_or_else(|_| json!({}));
    if let Some(obj) = value.as_object_mut() {
        obj.insert("goals".into(), json!(board.goals.len()));
        obj.insert("charge_days".into(), json!(board.charges.len()));
        obj.insert(
            "refusals".into(),
            json!(refusals.iter().map(|r| r.to_string()).collect::<Vec<_>>()),
        );
        obj.insert("skipped_lines".into(), json!(skipped));
        obj.insert("tenant".into(), json!(tenant));
    }
    Response::json(200, value)
}
