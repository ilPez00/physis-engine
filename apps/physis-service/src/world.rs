//! `observe` / `context` / `act` over HTTP — the three verbs the MCP server
//! already exposes, so a client that can reach praxis can also run the world.
//!
//! Nothing is defined here that did not exist: each handler calls the crate the
//! CLI and the MCP server call, and the confinement guard is
//! [`crate::confine`], the same one `/api/v1/discover` uses. A world route that
//! invented its own path check would be a second authority on the same question.
//!
//! Three honest limits, stated where the caller can read them rather than
//! discovered later:
//!
//! - `observe` appends to a store. It writes the tree's own `.physis` store
//!   unless `PHYSIS_STORE_DIR` redirects it, reports which one it used, and
//!   refuses any target outside `--scan-root`.
//! - `context` reads a world that must already exist; it never scans.
//! - `act` is two-step by design (preview, then apply) and re-previews at apply
//!   time, so a world that moved between the two answers is refused instead of
//!   overwritten. It appends no causal audit row — that is still the CLI's,
//!   named here so the gap is visible rather than assumed absent.

use crate::{confine, err, Config, Response};
use serde_json::{json, Value};

const DEFAULT_BUDGET: u64 = 800;
/// A packet is bounded output; a caller asking for a million tokens gets the
/// cap named in the answer instead of a 40 MB body.
const MAX_BUDGET: u64 = 8000;

fn body_json(body: Option<&str>) -> Result<Value, Response> {
    let text = body.unwrap_or("").trim();
    if text.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(text).map_err(|e| err(400, format!("body is not JSON: {e}")))
}

/// `POST /api/v1/observe` — scan the configured tree into the observation log.
pub fn observe(cfg: &Config, body: Option<&str>) -> Response {
    let value = match body_json(body) {
        Ok(v) => v,
        Err(response) => return response,
    };
    let requested = value.get("path").and_then(Value::as_str);
    let target = match confine(cfg, requested) {
        Ok(p) => p,
        Err(response) => return response,
    };
    let mut discover = physis_discover::scan::DiscoverConfig::default();
    match value.get("max_files").and_then(Value::as_u64) {
        Some(0) => {
            return err(
                400,
                "max_files must be a positive integer (0 would observe nothing; omit it for the default cap)",
            )
        }
        Some(n) => match usize::try_from(n) {
            Ok(cap) => discover.max_files = cap,
            Err(_) => return err(400, format!("max_files {n} does not fit this platform's usize")),
        },
        None => {}
    }
    match physis_runtime::Runtime::observe(&target, &discover) {
        Ok((rt, found)) => Response::json(
            200,
            json!({
                "path": target.display().to_string(),
                "revision": rt.snap.revision,
                "observations": rt.snap.observations.len(),
                "entities": rt.snap.entities.len(),
                "relations": rt.snap.edges.len(),
                "files": found.files,
                "dirs": found.dirs,
                "truncated": found.truncated,
                "store": physis_store::StorePaths::for_tree(&target)
                    .root
                    .display()
                    .to_string(),
            }),
        ),
        Err(e) => err(500, format!("observe failed: {e}")),
    }
}

/// `POST /api/v1/context` — the bounded packet for one object, from a world that
/// already exists.
pub fn context(cfg: &Config, body: Option<&str>) -> Response {
    let value = match body_json(body) {
        Ok(v) => v,
        Err(response) => return response,
    };
    let Some(target) = value.get("target").and_then(Value::as_str) else {
        return err(
            400,
            "context needs `target`: an object id such as `file:src/lib.rs`, `symbol:…` or `package:…`",
        );
    };
    let root = match confine(cfg, None) {
        Ok(p) => p,
        Err(response) => return response,
    };
    let asked = value
        .get("budget")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_BUDGET);
    let budget = asked.min(MAX_BUDGET) as usize;
    let env = physis_config::env::system();
    let rt = match physis_runtime::Runtime::load_with_env(&root, &env) {
        Ok(rt) => rt,
        Err(e) => {
            return err(
                500,
                format!("cannot read the world at {}: {e}", root.display()),
            )
        }
    };
    if rt.snap.observations.is_empty() {
        return err(
            409,
            format!(
                "no world at {}: observe the tree first, then ask for a packet",
                root.display()
            ),
        );
    }
    let dispatch = value
        .get("resolve_dispatch")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let packet = if dispatch {
        rt.context_dispatch(target, budget)
    } else {
        rt.context(target, budget)
    };
    let mut answer = json!(packet);
    let applied = budget as u64;
    if asked > applied {
        answer["budget_capped"] = json!({ "asked": asked, "applied": applied });
    }
    Response::json(200, answer)
}

/// `POST /api/v1/act` — preview a typed op, and apply it only when asked to.
///
/// Two steps because the second one is irreversible: a body without
/// `"apply": true` answers the plan and touches nothing. Applying re-computes
/// the preview inside `execute_preview`, which refuses when the world no longer
/// matches what the preview described, so a stale authorization cannot land on
/// changed bytes.
pub fn act(cfg: &Config, body: Option<&str>) -> Response {
    let value = match body_json(body) {
        Ok(v) => v,
        Err(response) => return response,
    };
    let Some(op_value) = value.get("op").cloned() else {
        return err(
            400,
            "act needs `op`: one typed op, e.g. {\"op\":{\"op\":\"write_file\",\"path\":\"a.txt\",\"content\":\"hi\"}}",
        );
    };
    let op: physis_act::Op = match serde_json::from_value(op_value) {
        Ok(op) => op,
        Err(e) => {
            return err(
                400,
                format!("`op` is not a typed act op (Mkdir/WriteFile/Move/Copy/Delete): {e}"),
            )
        }
    };
    let root = match confine(cfg, None) {
        Ok(p) => p,
        Err(response) => return response,
    };
    let engine = physis_act::ActEngine::new(&root);
    let preview = match engine.preview(&op) {
        Ok(p) => p,
        Err(e) => return err(400, format!("the op cannot be planned: {e}")),
    };
    let apply = value.get("apply").and_then(Value::as_bool).unwrap_or(false);
    if !apply {
        return Response::json(
            200,
            json!({
                "applied": false,
                "preview": preview,
                "apply_with": { "op": op, "apply": true,
                                "authorized": op.is_destructive() },
            }),
        );
    }
    if !preview.ok() {
        return Response::json(
            409,
            json!({
                "applied": false,
                "blocked": preview.blockers,
                "preview": preview,
            }),
        );
    }
    let authorized = value
        .get("authorized")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let actor = value.get("actor").and_then(Value::as_str);
    match engine.execute_preview(&preview, authorized, actor) {
        Ok(receipt) => Response::json(
            200,
            json!({
                "applied": true,
                "verified": receipt.verified,
                "transaction": receipt.transaction,
                "preview": preview,
                "causal_audit": "not written by this route; `physis act do` appends it",
            }),
        ),
        Err(e) => {
            let message = e.to_string();
            // A refusal is a conflict with the world or with the caller's
            // authorization, never a server fault — 409 keeps a client from
            // retrying it as if it were transient.
            let status = if message.starts_with("refused") {
                409
            } else {
                500
            };
            err(status, message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "t";

    fn cfg(root: Option<&std::path::Path>) -> Config {
        Config {
            token: TOKEN.into(),
            scan_root: root.map(|p| p.to_path_buf()),
            data_dir: None,
        }
    }

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "pub fn alpha() -> u32 { 1 }\n").unwrap();
        dir
    }

    fn call(cfg: &Config, path: &str, body: &str) -> crate::Response {
        crate::handle(cfg, "POST", path, Some(body), Some(TOKEN))
    }

    fn json(response: &crate::Response) -> Value {
        serde_json::from_str(&response.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}", response.body))
    }

    #[test]
    fn observe_without_a_scan_root_is_refused_not_run_in_the_cwd() {
        let r = call(&cfg(None), "/api/v1/observe", "{}");
        assert_eq!(r.status, 503);
        assert!(r.body.contains("--scan-root"), "{}", r.body);
    }

    #[test]
    fn observe_builds_a_world_and_names_the_store_it_wrote() {
        let dir = tree();
        let r = call(&cfg(Some(dir.path())), "/api/v1/observe", "{}");
        assert_eq!(r.status, 200, "{}", r.body);
        let v = json(&r);
        assert!(
            !v["revision"].as_str().unwrap_or_default().is_empty(),
            "{v}"
        );
        assert!(v["observations"].as_u64().unwrap() > 0, "{v}");
        let store = v["store"].as_str().unwrap();
        assert!(
            store.starts_with(&dir.path().canonicalize().unwrap().display().to_string()),
            "the store must sit in the tree it observed: {store}"
        );
    }

    #[test]
    fn observe_refuses_a_cap_of_zero_instead_of_silently_defaulting() {
        let dir = tree();
        let r = call(
            &cfg(Some(dir.path())),
            "/api/v1/observe",
            r#"{"max_files":0}"#,
        );
        assert_eq!(r.status, 400);
        assert!(r.body.contains("positive integer"), "{}", r.body);
    }

    #[test]
    fn observe_refuses_a_path_outside_the_scan_root() {
        let dir = tree();
        let outside = tempfile::tempdir().unwrap();
        let body = json!({ "path": outside.path().display().to_string() }).to_string();
        let r = call(&cfg(Some(dir.path())), "/api/v1/observe", &body);
        assert_eq!(r.status, 403, "{}", r.body);
    }

    #[test]
    fn context_says_to_observe_first_rather_than_answering_an_empty_packet() {
        let dir = tree();
        let r = call(
            &cfg(Some(dir.path())),
            "/api/v1/context",
            r#"{"target":"file:a.rs"}"#,
        );
        assert_eq!(r.status, 409, "{}", r.body);
        assert!(r.body.contains("observe the tree first"), "{}", r.body);
    }

    #[test]
    fn context_needs_a_target() {
        let dir = tree();
        let r = call(&cfg(Some(dir.path())), "/api/v1/context", "{}");
        assert_eq!(r.status, 400);
        assert!(r.body.contains("needs `target`"), "{}", r.body);
    }

    #[test]
    fn context_answers_the_packet_the_cli_would_for_the_same_object() {
        let dir = tree();
        let c = cfg(Some(dir.path()));
        assert_eq!(call(&c, "/api/v1/observe", "{}").status, 200);
        let r = call(&c, "/api/v1/context", r#"{"target":"file:a.rs"}"#);
        assert_eq!(r.status, 200, "{}", r.body);
        let v = json(&r);
        assert_eq!(v["object"], "file:a.rs");
        // The packet reports its own budget cut rather than dropping a section
        // silently; a capped ask must say so.
        let capped = call(
            &c,
            "/api/v1/context",
            r#"{"target":"file:a.rs","budget":999999}"#,
        );
        assert_eq!(capped.status, 200, "{}", capped.body);
        assert_eq!(json(&capped)["budget_capped"]["applied"], 8000);
    }

    #[test]
    fn act_previews_without_touching_the_tree() {
        let dir = tree();
        let body = r#"{"op":{"op":"write_file","path":"b.txt","content":"hi"}}"#;
        let r = call(&cfg(Some(dir.path())), "/api/v1/act", body);
        assert_eq!(r.status, 200, "{}", r.body);
        let v = json(&r);
        assert_eq!(v["applied"], false);
        assert!(
            !dir.path().join("b.txt").exists(),
            "a preview is not a write"
        );
    }

    #[test]
    fn act_applies_only_when_asked_and_verifies() {
        let dir = tree();
        let body = r#"{"op":{"op":"write_file","path":"b.txt","content":"hi"},"apply":true}"#;
        let r = call(&cfg(Some(dir.path())), "/api/v1/act", body);
        assert_eq!(r.status, 200, "{}", r.body);
        let v = json(&r);
        assert_eq!(v["applied"], true);
        assert_eq!(v["verified"], true);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
            "hi"
        );
    }

    #[test]
    fn act_refuses_a_destructive_op_without_authorization() {
        let dir = tree();
        let body = r#"{"op":{"op":"delete","path":"a.rs"},"apply":true}"#;
        let r = call(&cfg(Some(dir.path())), "/api/v1/act", body);
        assert_eq!(r.status, 409, "{}", r.body);
        assert!(r.body.contains("authorization"), "{}", r.body);
        assert!(
            dir.path().join("a.rs").exists(),
            "a refusal must not delete"
        );
    }

    #[test]
    fn act_reports_blockers_instead_of_applying_a_doomed_op() {
        let dir = tree();
        let body = r#"{"op":{"op":"delete","path":"missing.rs"},"apply":true,"authorized":true}"#;
        let r = call(&cfg(Some(dir.path())), "/api/v1/act", body);
        assert_eq!(r.status, 409, "{}", r.body);
        assert_eq!(json(&r)["applied"], false);
    }

    #[test]
    fn act_rejects_an_untyped_body_as_an_argument_error() {
        let dir = tree();
        let r = call(
            &cfg(Some(dir.path())),
            "/api/v1/act",
            r#"{"op":"write a file"}"#,
        );
        assert_eq!(r.status, 400);
        assert!(r.body.contains("typed act op"), "{}", r.body);
    }
}
