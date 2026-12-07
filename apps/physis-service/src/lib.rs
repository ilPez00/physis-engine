//! physis-service — the HTTP surface praxis already expects.
//!
//! This is a **compatibility** surface, not a design. A client in
//! `praxis_webapp/src/lib/physisProClient.ts` calls 25 paths; the table in
//! [`routes`] says, for each one, whether this engine answers it today, needs
//! capability that has not landed, or deliberately does not have it.
//!
//! Two rules make that table worth having:
//!
//! 1. **`501` is not `404`.** "This engine does not do that yet" and "wrong URL"
//!    are different answers, and a client can act on the difference. Every
//!    unimplemented route answers `501` with the plan section that will land it.
//! 2. **Nothing is fabricated to fill a shape.** A route whose numbers would come
//!    from a graph we do not have answers `501`, not zeros — zeros read as an
//!    empty world, which is a claim.
//!
//! Handling is a pure function of `(config, method, path, body, headers)` so the
//! whole surface is testable without a socket.

use physis_config::env::Env;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub mod coherence;
pub mod dream;
pub mod goals;
pub mod llm;
pub mod log;
pub mod routes;
pub mod wiki;
pub mod world;

/// What the server needs from the environment.
pub struct Config {
    /// Bearer token for every non-public route. Empty means the server refuses
    /// to start; a public-only engine is not a thing anyone asked for.
    pub token: String,
    /// The only tree `/api/v1/discover` may walk. A caller-named path is a
    /// filesystem read, so it is confined to a root the operator chose at
    /// launch — the same guard the retired engine had, and the reason this
    /// route stayed `501` until the guard existed.
    pub scan_root: Option<std::path::PathBuf>,
    /// Where the service keeps data it owns (the coherence log). `None` means
    /// the environment default; tests point it at a temp dir so they never
    /// touch the operator's `~/.physis`.
    pub data_dir: Option<std::path::PathBuf>,
}

pub struct Response {
    pub status: u16,
    pub body: String,
    pub content_type: &'static str,
    pub headers: BTreeMap<String, String>,
}

impl Response {
    /// A 501 that names what is missing and where it lands. This is the whole
    /// honesty mechanism of the surface, so it is one function, not a habit.
    pub fn not_implemented(route: &routes::Route) -> Self {
        let body = json!({
            "error": "not_implemented",
            "route": route.path,
            "capability": route.tier.as_str(),
            "planned_in": route.plan,
            "reason": route.reason,
        });
        Response::json(501, body)
    }

    pub fn json(status: u16, body: Value) -> Self {
        Response {
            status,
            body: serde_json::to_string(&body).unwrap_or_else(|_| "{}".into()),
            content_type: "application/json",
            headers: BTreeMap::new(),
        }
    }

    pub fn text(status: u16, body: impl Into<String>) -> Self {
        Response {
            status,
            body: body.into(),
            content_type: "text/plain; charset=utf-8",
            headers: BTreeMap::new(),
        }
    }
}

/// One `?key=value` from a query string. No decoding beyond `%20`/`+`: this
/// surface takes plain words, and a decoder that guesses is a decoder that
/// mangles the one query someone cared about.
pub(crate) fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if k == key {
            return Some(v.replace("%20", " ").replace('+', " "));
        }
    }
    None
}

pub(crate) fn err(status: u16, message: impl Into<String>) -> Response {
    Response::json(status, json!({ "error": message.into() }))
}

/// Resolve the route a request is for, if the table knows it.
///
/// Machine names are matched by prefix so a new machine becomes callable with no
/// table change — the roster is `physis_machines::CATALOG`, not a list here.
pub fn route_for(method: &str, path: &str) -> Option<(&'static routes::Route, Option<String>)> {
    for r in routes::ROUTES {
        if r.method == method && r.path == path {
            return Some((r, None));
        }
    }
    if let Some(name) = path.strip_prefix("/api/v1/machines/") {
        if !name.is_empty() && !name.contains('/') {
            let r = routes::ROUTES
                .iter()
                .find(|r| r.path == routes::MACHINE_PATH)?;
            return Some((r, Some(name.to_string())));
        }
    }
    None
}

/// Handle one request. `auth` is the bearer token the caller presented.
pub fn handle(
    cfg: &Config,
    method: &str,
    path: &str,
    body: Option<&str>,
    auth: Option<&str>,
) -> Response {
    handle_with(cfg, method, path, "", body, auth, None)
}

/// As [`handle`], with the raw query string and the caller's tenant.
///
/// The tenant comes from `X-Physis-User`; absent, the shared `_default`
/// namespace is used. It is a *parameter* rather than a field on the log line
/// so a handler cannot forget to scope a read.
#[allow(clippy::too_many_arguments)]
pub fn handle_with(
    cfg: &Config,
    method: &str,
    path: &str,
    query: &str,
    body: Option<&str>,
    auth: Option<&str>,
    tenant: Option<&str>,
) -> Response {
    let tenant = tenant
        .filter(|t| !t.trim().is_empty())
        .unwrap_or("_default");
    let data = cfg.data_dir.as_deref();
    let Some((route, param)) = route_for(method, path) else {
        return err(404, "not found");
    };

    if !route.public && (cfg.token.trim().is_empty() || auth != Some(cfg.token.as_str())) {
        return err(401, "missing or invalid bearer token");
    }

    match route.tier {
        routes::Tier::Now if route.path == "/api/v1/discover" => discover(cfg, body),
        routes::Tier::Now if route.path == "/api/v1/observe" => world::observe(cfg, body),
        routes::Tier::Now if route.path == "/api/v1/context" => world::context(cfg, body),
        routes::Tier::Now if route.path == "/api/v1/act" => world::act(cfg, body),
        routes::Tier::Now if route.path == "/api/v1/wiki/search" => wiki::search(cfg, body),
        routes::Tier::Now if route.path == "/api/v1/wiki/index" => wiki::index(cfg, body),
        routes::Tier::Now if route.path.starts_with("/api/v1/coherence") => match route.path {
            "/api/v1/coherence/register" => coherence::register(data, body, tenant),
            "/api/v1/coherence/nodes" => coherence::recall(data, query, tenant, embed_text),
            "/api/v1/coherence/nodes/all" => coherence::nodes_all(data, query, tenant),
            "/api/v1/coherence/snapshot" => coherence::snapshot(data, tenant),
            other => err(501, format!("no coherence handler for {other}")),
        },
        routes::Tier::Now if route.path == "/api/v1/providers" => llm::providers(
            cfg.scan_root
                .as_deref()
                .unwrap_or(std::path::Path::new(".")),
        ),
        routes::Tier::Now if route.path == "/api/v1/chat" => llm::chat(
            cfg.scan_root
                .as_deref()
                .unwrap_or(std::path::Path::new(".")),
            body,
        ),
        routes::Tier::Now if route.path == "/api/v1/goals" => goals::register(data, body, tenant),
        routes::Tier::Now if route.path == "/api/v1/dream/generate" => {
            dream::generate(data, body, tenant)
        }
        routes::Tier::Now if route.path == "/api/v1/dream/grade" => {
            dream::grade(data, body, tenant)
        }
        routes::Tier::Now if route.path == "/api/v1/dream/grades" => {
            dream::grades(data, query, tenant)
        }
        routes::Tier::Now if route.path == "/api/v1/lifeos/charge" => {
            goals::charge(data, body, tenant)
        }
        routes::Tier::Now if route.path == "/api/v1/lifeos/goal" => {
            goals::lifeos_goal(data, body, tenant)
        }
        routes::Tier::Now if route.path == "/api/v1/lifeos/today" => goals::today(data, tenant),
        routes::Tier::Now if route.path == "/api/v1/pdca/plan" => goals::plan(data, query, tenant),
        routes::Tier::Now if route.path == "/api/v1/pdca/act" => goals::act(data, body, tenant),
        routes::Tier::Now if route.path.starts_with("/api/v1/holarchy") => match route.path {
            "/api/v1/holarchy/edge" => coherence::holarchy_edge(data, body, tenant),
            "/api/v1/holarchy/snapshot" => coherence::holarchy_snapshot(data, tenant),
            other => err(501, format!("no holarchy handler for {other}")),
        },
        routes::Tier::Now => match handler(route.path, param.as_deref(), body) {
            Ok(response) => response,
            Err(message) => err(400, message),
        },
        routes::Tier::NeedsConcepts | routes::Tier::Absent => Response::not_implemented(route),
    }
}

/// `POST /api/v1/discover` — walk a caller-named path, but only inside the root
/// the operator named at launch.
///
/// A discovery request is a filesystem read with an attacker-controlled path.
/// The guard is therefore not advisory: both sides are canonicalised (so `..`
/// and symlinks resolve before the comparison) and the request is refused
/// unless the resolved path is inside the resolved root. Refusal is `403` with
/// the root named, because an operator debugging this needs to know which tree
/// the engine will agree to look at.
/// Resolve a caller-named path and refuse it unless it is inside the tree the
/// operator named at launch.
///
/// Every route that reads a path the *caller* chose goes through here. The guard
/// is not advisory: both sides are canonicalised (so `..` and symlinks resolve
/// before the comparison) and the request is refused with `403` naming the root,
/// because an operator debugging this needs to know which tree the engine will
/// agree to look at.
pub(crate) fn confine(
    cfg: &Config,
    requested: Option<&str>,
) -> Result<std::path::PathBuf, Response> {
    let Some(root) = cfg.scan_root.as_ref() else {
        return Err(err(
            503,
            "no scan root configured: start the service with --scan-root (or PHYSIS_SCAN_ROOT) naming the one tree it may walk",
        ));
    };
    let Ok(root) = root.canonicalize() else {
        return Err(err(
            503,
            format!("scan root {} does not exist", root.display()),
        ));
    };
    // A relative request is relative to the root, never to the process cwd:
    // otherwise the same JSON would mean different trees on different hosts.
    let candidate = match requested.filter(|p| !p.trim().is_empty()) {
        Some(p) => {
            let p = std::path::Path::new(p);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                root.join(p)
            }
        }
        None => root.clone(),
    };
    let Ok(candidate) = candidate.canonicalize() else {
        return Err(err(
            400,
            "path does not exist (it is resolved before the root check)",
        ));
    };
    if !candidate.starts_with(&root) {
        return Err(err(
            403,
            format!(
                "refusing to walk {}: outside the scan root {}",
                candidate.display(),
                root.display()
            ),
        ));
    }
    Ok(candidate)
}

fn discover(cfg: &Config, body: Option<&str>) -> Response {
    let requested = match body.and_then(|b| serde_json::from_str::<Value>(b).ok()) {
        Some(v) => v.get("path").and_then(|p| p.as_str()).map(str::to_string),
        None => None,
    };
    let candidate = match confine(cfg, requested.as_deref()) {
        Ok(p) => p,
        Err(response) => return response,
    };
    let root = cfg
        .scan_root
        .as_ref()
        .and_then(|r| r.canonicalize().ok())
        .unwrap_or_else(|| candidate.clone());

    let found = physis_discover::scan::discover_tree(
        &candidate,
        &physis_discover::scan::DiscoverConfig::default(),
    );
    Response::json(
        200,
        json!({
            "path": candidate.display().to_string(),
            "root": root.display().to_string(),
            "files": found.files,
            "dirs": found.dirs,
            "rust_files": found.rust_files,
            "parsed_files": found.parsed_files,
            "truncated": found.truncated,
            "observations": found.observations.len(),
        }),
    )
}

thread_local! {
    /// The corpus, its vectors and the embedder that made them — built once per
    /// thread. The service handles one request at a time on one thread, so a
    /// `thread_local` is the honest scope: a `static` would need the embedder to
    /// be `Sync`, which the `Embed` trait does not promise.
    static ENGINE: std::cell::RefCell<Option<(physis_projection::embed::Selected, physis_classify::classify::Prepared)>> =
        const { std::cell::RefCell::new(None) };
}

/// Prepare the classifier once and report what it prepared with.
///
/// The corpus is 968 entries. Embedding them over HTTP is ~1,000 round trips,
/// which must not happen inside the first request (praxis times out at 5 s), so
/// `main` calls this before it starts serving. Embeddings are memoised on disk:
/// the first start pays, later starts replay from `~/.physis/embed-cache`.
pub fn warm_up() -> String {
    ENGINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let (selected, prepared) = engine_slot(&mut slot);
        format!(
            "classifier ready: {} entries, embedder={} semantic={}",
            prepared.len(),
            selected.label,
            selected.semantic
        )
    })
}

fn engine_slot(
    slot: &mut Option<(
        physis_projection::embed::Selected,
        physis_classify::classify::Prepared,
    )>,
) -> &mut (
    physis_projection::embed::Selected,
    physis_classify::classify::Prepared,
) {
    slot.get_or_insert_with(|| {
        let selected = physis_projection::embed::select(768);
        // Disk memo, keyed by the embedder's own label: a backend change
        // invalidates the cache instead of mixing vectors from two models.
        let cache_dir = physis_config::env::system()
            .get("PHYSIS_EMBED_CACHE_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                let home = physis_config::env::system()
                    .get("HOME")
                    .unwrap_or_else(|| ".".into());
                std::path::PathBuf::from(home)
                    .join(".physis")
                    .join("embed-cache")
            });
        let _ = std::fs::create_dir_all(&cache_dir);
        let cached = physis_projection::embed::DiskMemoEmbedder::new(
            selected.embedder,
            cache_dir,
            format!("classify-{}", selected.label),
        );
        let prepared =
            physis_classify::classify::Prepared::new(physis_classify::corpus::embedded(), &cached);
        let selected = physis_projection::embed::Selected {
            embedder: Box::new(cached),
            label: selected.label,
            semantic: selected.semantic,
        };
        (selected, prepared)
    })
}

/// The warmed embedder's identity, without re-selecting it.
///
/// A fresh `select(768)` probes every configured backend; with no model server
/// that is a measured **60 s** stall inside a request that only reports a
/// label. `/stats` and `/embedder` used to pay it on every call.
fn embedder_facts() -> (&'static str, usize, bool) {
    ENGINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let (selected, _) = engine_slot(&mut slot);
        (
            selected.label,
            selected.embedder.dimension(),
            selected.semantic,
        )
    })
}

/// Embed one string with the warmed embedder. Used by coherence recall, which
/// compares a query against beliefs rather than against the corpus.
fn embed_text(text: &str) -> Vec<f32> {
    ENGINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let (selected, _) = engine_slot(&mut slot);
        selected.embedder.embed(text)
    })
}

/// Classify one string into its cell, if the classifier is willing to claim one.
/// `None` means unclassified — the caller must not invent a cell for it.
pub(crate) fn engine_cell(text: &str) -> Option<physis_classify::Cell> {
    ENGINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let (selected, prepared) = engine_slot(&mut slot);
        let outcome = prepared.classify(
            physis_classify::corpus::embedded(),
            &*selected.embedder,
            selected.semantic,
            text,
            1,
        );
        outcome.cell().cloned()
    })
}

fn engine_classify(text: &str, max: usize) -> Value {
    ENGINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let (selected, prepared) = engine_slot(&mut slot);
        let outcome = prepared.classify(
            physis_classify::corpus::embedded(),
            &*selected.embedder,
            selected.semantic,
            text,
            max,
        );
        serde_json::to_value(outcome)
            .unwrap_or_else(|_| json!({"kind":"unknown","reason":"unserialisable"}))
    })
}

fn handler(path: &str, param: Option<&str>, body: Option<&str>) -> Result<Response, String> {
    match path {
        // The retired engine answered the bare JSON string "ok". A client that
        // only checks the status code still works, but `capabilities` lets one
        // that cares hide a surface this engine refuses instead of rendering an
        // error — which is the difference between a degraded page and a broken
        // one. The list is derived from the route table, never hand-kept.
        "/health" => Ok(Response::json(
            200,
            json!({
                "status": "ok",
                "engine": "physis-next",
                "version": env!("CARGO_PKG_VERSION"),
                "capabilities": routes::ROUTES
                    .iter()
                    .filter(|r| r.tier == routes::Tier::Now && r.path != "/health")
                    .map(|r| r.path.trim_start_matches("/api/v1/").to_string())
                    .collect::<Vec<_>>(),
                "routes": {
                    "total": routes::ROUTES.len(),
                    "available": routes::ROUTES.iter().filter(|r| r.tier == routes::Tier::Now).count(),
                },
            }),
        )),

        "/api/v1/embedder" => {
            let (kind, dim, semantic) = embedder_facts();
            Ok(Response::json(
                200,
                json!({
                    "kind": kind,
                    "dim": dim,
                    "semantic": semantic,
                    "degraded": !semantic,
                    "self_test": semantic,
                }),
            ))
        }

        "/api/v1/machines" => {
            let machines: Vec<Value> = physis_machines::CATALOG
                .iter()
                .map(|m| {
                    json!({
                        "name": m.name,
                        "modality": m.perceives,
                        "primitive": m.primitive,
                        // A machine with a graph half is "live" for its pure half
                        // and says so in the answer, not in a status field.
                        "status": "live",
                        "refuses": m.refuses,
                    })
                })
                .collect();
            Ok(Response::json(200, json!({ "machines": machines })))
        }

        routes::MACHINE_PATH => {
            let name = param.ok_or("missing machine name")?;
            let input: Value = match body {
                Some(b) if !b.trim().is_empty() => {
                    serde_json::from_str(b).map_err(|e| format!("invalid json body: {e}"))?
                }
                _ => json!({}),
            };
            match physis_machines::dispatch::run(name, &input) {
                Ok(answer) => Ok(Response::json(200, answer)),
                Err(message) => {
                    // An unknown machine is a 404 with the roster in the message;
                    // bad input is a 400. Both are the caller's fault, and the
                    // message is the instruction.
                    let status = if message.starts_with("unknown machine") {
                        404
                    } else {
                        400
                    };
                    Ok(err(status, message))
                }
            }
        }

        "/api/v1/stats" => {
            // Our numbers, not the retired engine's. Its `mapper`/`core` blocks
            // counted a graph this engine does not hold; reporting zeros under
            // those keys would read as an empty world. What is here is what can
            // be counted: the catalogue, the axis, the embedder, and the surface
            // itself — including how much of it is still a refusal.
            let available = routes::ROUTES
                .iter()
                .filter(|r| r.tier == routes::Tier::Now)
                .count();
            let (embedder_kind, embedder_dim, embedder_semantic) = embedder_facts();
            let domains = physis_machines::semiotic_grid::domains_from(None);
            Ok(Response::json(
                200,
                json!({
                    "engine": "physis-next",
                    "version": env!("CARGO_PKG_VERSION"),
                    "machines": physis_machines::CATALOG.len(),
                    "cells": physis_machines::semiotic_grid::cell_count(&domains),
                    "domains": domains.len(),
                    "modes": physis_machines::semiotic_grid::MODES.len(),
                    "embedder": {
                        "kind": embedder_kind,
                        "dim": embedder_dim,
                        "semantic": embedder_semantic,
                        "degraded": !embedder_semantic,
                    },
                    "corpus": {
                        "entries": physis_classify::corpus::embedded().entries.len(),
                        "off_axis": physis_classify::corpus::embedded().off_axis,
                        "unmapped": physis_classify::corpus::embedded().unmapped,
                        "mode_monocultures": physis_classify::corpus::embedded()
                            .monoculture()
                            .iter()
                            .map(|m| m.source.clone())
                            .collect::<Vec<_>>(),
                    },
                    "routes": {
                        "total": routes::ROUTES.len(),
                        "available": available,
                        "not_implemented": routes::ROUTES.len() - available,
                    },
                }),
            ))
        }

        "/api/v1/classify" => {
            let body: Value = match body {
                Some(b) if !b.trim().is_empty() => {
                    serde_json::from_str(b).map_err(|e| format!("invalid json body: {e}"))?
                }
                _ => json!({}),
            };
            let text = body.get("text").and_then(|t| t.as_str()).unwrap_or("");
            let max = body.get("max").and_then(|m| m.as_u64()).unwrap_or(3) as usize;
            // 200 with a tagged outcome, not 4xx/5xx: the request was understood
            // and the classification ran. "degraded" and "unknown" are answers,
            // and a status code is a statement about the request.
            Ok(Response::json(200, engine_classify(text, max)))
        }

        "/api/v1/semiotic/grid" => {
            // The axis, not the population. `activation` is 0 because no records
            // have been classified into these cells yet — reporting a number we
            // did not measure would be the fabrication this surface avoids.
            let domains = physis_machines::semiotic_grid::domains_from(None);
            let mut cells = Vec::new();
            for domain in &domains {
                for mode in physis_machines::semiotic_grid::MODES {
                    cells.push(json!({
                        "domain": domain,
                        "mode": mode,
                        "entries": Vec::<String>::new(),
                        "activation": 0.0,
                    }));
                }
            }
            Ok(Response::json(
                200,
                json!({
                    "cells": cells,
                    "source": "axis-only: no classified records loaded",
                    "domains": domains,
                    "modes": physis_machines::semiotic_grid::MODES,
                }),
            ))
        }

        other => Err(format!("no handler for {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config {
            token: "t".into(),
            scan_root: None,
            data_dir: None,
        }
    }

    #[test]
    fn health_and_embedder_are_public_and_everything_else_is_not() {
        let c = cfg();
        assert_eq!(handle(&c, "GET", "/health", None, None).status, 200);
        assert_eq!(
            handle(&c, "GET", "/api/v1/embedder", None, None).status,
            200
        );
        assert_eq!(
            handle(&c, "GET", "/api/v1/machines", None, None).status,
            401
        );
        assert_eq!(
            handle(&c, "GET", "/api/v1/machines", None, Some("wrong")).status,
            401
        );
    }

    #[test]
    fn the_501_contract_still_renders_a_planned_refusal_and_404_stays_different() {
        // Every praxis route answers now, so the refusal contract has no live
        // example left. The contract itself is still load-bearing: the next
        // route added as `NeedsConcepts` gets this body, and a `501` that cannot
        // name its plan is a refusal nobody can act on.
        let synthetic = routes::Route {
            method: "GET",
            path: "/api/v1/not-yet",
            public: false,
            tier: routes::Tier::NeedsConcepts,
            plan: "docs/plans/example.md#b9",
            reason: "example",
        };
        let r = Response::not_implemented(&synthetic);
        assert_eq!(r.status, 501);
        let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(body["error"], "not_implemented");
        assert_eq!(body["route"], "/api/v1/not-yet");
        assert!(
            body["planned_in"].as_str().unwrap().contains("b9"),
            "{body}"
        );

        // A path the table does not know is still a 404 — the two answers differ.
        let c = cfg();
        assert_eq!(
            handle(&c, "GET", "/api/v1/nope", None, Some("t")).status,
            404
        );
    }

    #[test]
    fn the_machine_roster_is_the_catalog_and_not_a_second_list() {
        let c = cfg();
        let r = handle(&c, "GET", "/api/v1/machines", None, Some("t"));
        assert_eq!(r.status, 200);
        let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        let listed = body["machines"].as_array().unwrap().len();
        assert_eq!(listed, physis_machines::CATALOG.len());
        assert!(body["machines"][0]["refuses"].is_string());
    }

    #[test]
    fn running_a_machine_goes_through_the_dispatcher() {
        let c = cfg();
        let body = r#"{"notes":[60,64,67],"motif_len":4}"#;
        let r = handle(
            &c,
            "POST",
            "/api/v1/machines/harmony",
            Some(body),
            Some("t"),
        );
        assert_eq!(r.status, 200, "{}", r.body);
        let out: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(out["intervals"], serde_json::json!([4, 3]));
    }

    #[test]
    fn an_unknown_machine_is_404_with_the_roster_in_the_message() {
        let c = cfg();
        let r = handle(&c, "POST", "/api/v1/machines/nope", Some("{}"), Some("t"));
        assert_eq!(r.status, 404);
        assert!(r.body.contains("chronos"), "{}", r.body);
    }

    #[test]
    fn bad_machine_input_is_400_and_says_which_field() {
        let c = cfg();
        let r = handle(
            &c,
            "POST",
            "/api/v1/machines/harmony",
            Some("{}"),
            Some("t"),
        );
        assert_eq!(r.status, 400);
        assert!(r.body.contains("notes"), "{}", r.body);
    }

    #[test]
    fn the_grid_reports_its_axis_and_admits_it_holds_no_records() {
        let c = cfg();
        let r = handle(&c, "GET", "/api/v1/semiotic/grid", None, Some("t"));
        assert_eq!(r.status, 200);
        let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        let cells = body["cells"].as_array().unwrap();
        assert_eq!(cells.len(), 5 * 14);
        assert_eq!(cells[0]["activation"], 0.0);
        assert!(body["source"].as_str().unwrap().contains("axis-only"));
    }
}

#[cfg(test)]
mod discover_tests {
    use super::*;
    use std::io::Write;

    fn root_with_file() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut f = std::fs::File::create(dir.path().join("a.rs")).expect("write");
        writeln!(f, "fn main() {{}}").expect("write");
        dir
    }

    fn bare() -> Config {
        Config {
            token: "t".into(),
            scan_root: None,
            data_dir: None,
        }
    }

    fn with_root(dir: &tempfile::TempDir) -> Config {
        Config {
            token: "t".into(),
            scan_root: Some(dir.path().to_path_buf()),
            data_dir: None,
        }
    }

    #[test]
    fn discovery_without_a_scan_root_is_503_not_a_cwd_scan() {
        let r = handle(&bare(), "POST", "/api/v1/discover", Some("{}"), Some("t"));
        assert_eq!(r.status, 503);
        assert!(r.body.contains("--scan-root"), "{}", r.body);
    }

    #[test]
    fn discovery_inside_the_root_reports_real_counts() {
        let dir = root_with_file();
        let r = handle(
            &with_root(&dir),
            "POST",
            "/api/v1/discover",
            Some("{}"),
            Some("t"),
        );
        assert_eq!(r.status, 200, "{}", r.body);
        let body: Value = serde_json::from_str(&r.body).unwrap();
        assert!(body["files"].as_u64().unwrap() >= 1, "{body}");
        assert_eq!(
            body["root"],
            dir.path().canonicalize().unwrap().display().to_string()
        );
    }

    #[test]
    fn a_traversal_out_of_the_root_is_refused_with_the_root_named() {
        let dir = root_with_file();
        let r = handle(
            &with_root(&dir),
            "POST",
            "/api/v1/discover",
            Some(r#"{"path":"../../.."}"#),
            Some("t"),
        );
        assert_eq!(r.status, 403, "{}", r.body);
        assert!(r.body.contains("outside the scan root"), "{}", r.body);
        // And an absolute path elsewhere is refused the same way.
        let r = handle(
            &with_root(&dir),
            "POST",
            "/api/v1/discover",
            Some(r#"{"path":"/etc"}"#),
            Some("t"),
        );
        assert_eq!(r.status, 403, "{}", r.body);
    }

    #[test]
    fn a_relative_request_is_resolved_against_the_root_not_the_process_cwd() {
        let dir = root_with_file();
        let r = handle(
            &with_root(&dir),
            "POST",
            "/api/v1/discover",
            Some(r#"{"path":"."}"#),
            Some("t"),
        );
        assert_eq!(r.status, 200, "{}", r.body);
        let body: Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(body["path"], body["root"]);
    }
}

#[cfg(test)]
mod classify_tests {

    /// The route's contract is the tagged outcome, and that is a pure function
    /// of the classifier's verdict. Testing it here keeps the suite hermetic:
    /// the alternative was to hit the real embedder, which opens a socket, needs
    /// ollama running, and takes a minute on a cold cache. `physis-classify`'s
    /// own tests cover degraded/unknown/classified; the live route is covered by
    /// `scripts/service-loop.sh`.
    #[test]
    fn every_verdict_serialises_with_its_tag_and_cell_only_when_claimed() {
        let classified = physis_classify::Outcome::Classified {
            cell: physis_classify::Cell {
                domain: "FABRICATE".into(),
                mode: "CREATE".into(),
            },
            score: 0.7,
            entries: vec![],
        };
        let v = serde_json::to_value(&classified).unwrap();
        assert_eq!(v["kind"], "classified");
        assert_eq!(v["cell"]["domain"], "FABRICATE");

        let degraded = physis_classify::Outcome::Degraded {
            reason: "random projection".into(),
        };
        let v = serde_json::to_value(&degraded).unwrap();
        assert_eq!(v["kind"], "degraded");
        assert!(
            v.get("cell").is_none(),
            "a degraded answer must claim no cell"
        );

        let unknown = physis_classify::Outcome::Unknown {
            reason: "under the floor".into(),
        };
        let v = serde_json::to_value(&unknown).unwrap();
        assert_eq!(v["kind"], "unknown");
        assert!(v.get("cell").is_none());
    }
}

#[cfg(test)]
mod stats_tests {
    use super::*;

    #[test]
    fn stats_reports_our_numbers_and_admits_the_refusals() {
        let c = Config {
            token: "t".into(),
            scan_root: None,
            data_dir: None,
        };
        let r = handle(&c, "GET", "/api/v1/stats", None, Some("t"));
        assert_eq!(r.status, 200, "{}", r.body);
        let b: Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(b["engine"], "physis-next");
        assert_eq!(
            b["machines"].as_u64().unwrap() as usize,
            physis_machines::CATALOG.len()
        );
        assert_eq!(b["cells"], 70);
        // The surface reports how much of itself is still a refusal, so a green
        // /stats cannot be mistaken for a complete contract.
        assert_eq!(
            b["routes"]["total"].as_u64().unwrap() as usize,
            routes::ROUTES.len()
        );
        assert_eq!(
            b["routes"]["not_implemented"].as_u64().unwrap(),
            0,
            "every route answers now; the field stays because the next refusal must show up here"
        );
        // And it must not carry the retired engine's graph blocks.
        assert!(b.get("mapper").is_none());
        assert!(b.get("core").is_none());
    }

    fn temp_cfg() -> (Config, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        (
            Config {
                token: "t".into(),
                scan_root: None,
                data_dir: Some(dir.path().to_path_buf()),
            },
            dir,
        )
    }

    fn post(
        c: &Config,
        path: &str,
        body: serde_json::Value,
        tenant: Option<&str>,
    ) -> (u16, serde_json::Value) {
        let r = handle_with(
            c,
            "POST",
            path,
            "",
            Some(&body.to_string()),
            Some("t"),
            tenant,
        );
        (
            r.status,
            serde_json::from_str(&r.body).unwrap_or(serde_json::Value::Null),
        )
    }

    fn get(c: &Config, path: &str, query: &str, tenant: Option<&str>) -> (u16, serde_json::Value) {
        let r = handle_with(c, "GET", path, query, None, Some("t"), tenant);
        (
            r.status,
            serde_json::from_str(&r.body).unwrap_or(serde_json::Value::Null),
        )
    }

    #[test]
    fn a_registered_belief_is_listed_and_registers_idempotently() {
        let (c, _dir) = temp_cfg();
        let (status, body) = post(
            &c,
            "/api/v1/coherence/register",
            serde_json::json!({"input": "the line output is stable"}),
            None,
        );
        assert_eq!(status, 200, "{body}");
        let id = body["node_id"].as_str().expect("node_id").to_string();

        // Same label again: same id, one belief, not two.
        let (_, again) = post(
            &c,
            "/api/v1/coherence/register",
            serde_json::json!({"input": "the line output is stable"}),
            None,
        );
        assert_eq!(again["node_id"], id.as_str());

        let (status, listed) = get(&c, "/api/v1/coherence/nodes/all", "limit=500", None);
        assert_eq!(status, 200);
        assert_eq!(listed["results"].as_array().unwrap().len(), 1, "{listed}");
        assert_eq!(listed["results"][0]["id"], id.as_str());
        assert_eq!(listed["results"][0]["label"], "the line output is stable");
    }

    #[test]
    fn a_belief_needs_text_and_an_empty_register_is_refused() {
        let (c, _dir) = temp_cfg();
        let (status, body) = post(
            &c,
            "/api/v1/coherence/register",
            serde_json::json!({}),
            None,
        );
        assert_eq!(status, 400);
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("non-empty `input`"),
            "{body}"
        );
    }

    #[test]
    fn tenants_never_see_each_others_beliefs() {
        let (c, _dir) = temp_cfg();
        post(
            &c,
            "/api/v1/coherence/register",
            serde_json::json!({"input": "anna's belief"}),
            Some("anna"),
        );
        post(
            &c,
            "/api/v1/coherence/register",
            serde_json::json!({"input": "bruno's belief"}),
            Some("bruno"),
        );

        let (_, anna) = get(&c, "/api/v1/coherence/nodes/all", "", Some("anna"));
        assert_eq!(anna["results"].as_array().unwrap().len(), 1, "{anna}");
        assert_eq!(anna["results"][0]["label"], "anna's belief");

        let (_, shared) = get(&c, "/api/v1/coherence/nodes/all", "", None);
        assert_eq!(shared["results"].as_array().unwrap().len(), 0, "{shared}");
    }

    #[test]
    fn a_holarchy_edge_needs_two_registered_nodes_and_folds_into_the_snapshot() {
        let (c, _dir) = temp_cfg();
        let (_, parent) = post(
            &c,
            "/api/v1/coherence/register",
            serde_json::json!({"input": "project"}),
            None,
        );
        let (_, child) = post(
            &c,
            "/api/v1/coherence/register",
            serde_json::json!({"input": "task"}),
            None,
        );
        let pid = parent["node_id"].as_str().unwrap().to_string();
        let cid = child["node_id"].as_str().unwrap().to_string();

        // Unknown end: 404, because the praxis caller reports "unknown node" on
        // any non-2xx and creating the node would make that message a lie.
        let (status, _) = post(
            &c,
            "/api/v1/holarchy/edge",
            serde_json::json!({"source": pid, "target": "belief:nope"}),
            None,
        );
        assert_eq!(status, 404);

        let (status, body) = post(
            &c,
            "/api/v1/holarchy/edge",
            serde_json::json!({"source": pid, "target": cid}),
            None,
        );
        assert_eq!(status, 201, "{body}");
        assert_eq!(body["status"], "edge_added");

        let (status, snap) = get(&c, "/api/v1/holarchy/snapshot", "", None);
        assert_eq!(status, 200);
        assert_eq!(snap["holarchy"][&pid][0], cid.as_str());
        assert_eq!(snap["cycles"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn the_snapshot_reports_contradictions_instead_of_resolving_them() {
        let (c, _dir) = temp_cfg();
        let (_, a) = post(
            &c,
            "/api/v1/coherence/register",
            serde_json::json!({"input": "the line runs hot"}),
            None,
        );
        let (_, b) = post(
            &c,
            "/api/v1/coherence/register",
            serde_json::json!({"input": "the line runs cold"}),
            None,
        );
        let (id_a, id_b) = (
            a["node_id"].as_str().unwrap(),
            b["node_id"].as_str().unwrap(),
        );
        let (status, _) = post(
            &c,
            "/api/v1/holarchy/edge",
            serde_json::json!({"source": id_a, "target": id_b}),
            None,
        );
        assert_eq!(status, 201);

        let (status, snap) = get(&c, "/api/v1/coherence/snapshot", "", None);
        assert_eq!(status, 200);
        // A containment edge is not a contradiction: the folds stay separate.
        assert_eq!(
            snap["contradictions"].as_array().unwrap().len(),
            0,
            "{snap}"
        );
        assert_eq!(snap["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(snap["holarchy"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn a_goal_is_registered_with_no_progress_claimed() {
        let (c, _dir) = temp_cfg();
        let (status, body) = post(
            &c,
            "/api/v1/goals",
            serde_json::json!({"prompt": "ship the release"}),
            None,
        );
        assert_eq!(status, 200, "{body}");
        assert!(body["goal"]["id"].as_str().unwrap().starts_with("goal:"));
        assert!(
            body["goal"]["progress"].is_null(),
            "a fresh goal is unmeasured, not 0 %: {body}"
        );
        assert_eq!(body["goal"]["cycles"], 0);
    }

    #[test]
    fn the_plan_reports_an_unmeasured_goal_as_unmeasured() {
        let (c, _dir) = temp_cfg();
        post(
            &c,
            "/api/v1/goals",
            serde_json::json!({"prompt": "ship the release"}),
            None,
        );
        let (status, plan) = get(&c, "/api/v1/pdca/plan", "", None);
        assert_eq!(status, 200, "{plan}");
        assert_eq!(plan["planned"].as_array().unwrap().len(), 0);
        assert_eq!(plan["unmeasured"].as_array().unwrap().len(), 1);
        assert_eq!(plan["goals"], 1);
    }

    #[test]
    fn acting_without_evidence_records_the_cycle_and_claims_nothing() {
        let (c, _dir) = temp_cfg();
        let (_, created) = post(
            &c,
            "/api/v1/goals",
            serde_json::json!({"prompt": "ship the release"}),
            None,
        );
        let id = created["goal"]["id"].as_str().unwrap().to_string();
        let (status, body) = post(
            &c,
            "/api/v1/pdca/act",
            serde_json::json!({"action": "wrote the notes", "goal_id": id}),
            None,
        );
        assert_eq!(status, 200, "{body}");
        assert!(body["progress"].is_null(), "{body}");
        assert!(body["measured_by"].is_null());

        let (_, plan) = get(&c, "/api/v1/pdca/plan", "", None);
        assert_eq!(plan["unmeasured"][0]["cycles"], 1);
        assert_eq!(plan["planned"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn acting_on_an_unknown_goal_is_404_and_creates_nothing() {
        let (c, _dir) = temp_cfg();
        let (status, body) = post(
            &c,
            "/api/v1/pdca/act",
            serde_json::json!({"action": "a", "goal_id": "goal:typo"}),
            None,
        );
        assert_eq!(status, 404, "{body}");
        let (_, plan) = get(&c, "/api/v1/pdca/plan", "", None);
        assert_eq!(plan["goals"], 0);
    }

    #[test]
    fn goals_are_tenant_scoped_like_beliefs() {
        let (c, _dir) = temp_cfg();
        post(
            &c,
            "/api/v1/goals",
            serde_json::json!({"prompt": "anna's goal"}),
            Some("anna"),
        );
        post(
            &c,
            "/api/v1/goals",
            serde_json::json!({"prompt": "bruno's goal"}),
            Some("bruno"),
        );
        let (_, anna) = get(&c, "/api/v1/pdca/plan", "", Some("anna"));
        assert_eq!(anna["goals"], 1);
        assert_eq!(anna["unmeasured"][0]["prompt"], "anna's goal");
    }

    #[test]
    fn providers_reports_the_one_resolver_this_tree_has() {
        let (c, _dir) = temp_cfg();
        let (status, body) = get(&c, "/api/v1/providers", "", None);
        assert_eq!(status, 200, "{body}");
        let list = body["providers"].as_array().expect("providers array");
        assert_eq!(list.len(), 1, "one resolver, one entry: {body}");
        assert!(list[0]["label"].is_string());
        assert!(list[0]["kind"].is_string());
        assert!(body["enabled"].is_boolean());
    }

    #[test]
    fn chat_with_no_message_is_refused_before_any_provider_is_consulted() {
        let (c, _dir) = temp_cfg();
        let (status, body) = post(
            &c,
            "/api/v1/chat",
            serde_json::json!({"messages": []}),
            None,
        );
        assert_eq!(status, 400, "{body}");
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("non-empty message"),
            "{body}"
        );
    }

    #[test]
    fn a_declared_charge_defers_the_expensive_goal_instead_of_hiding_it() {
        let (c, _dir) = temp_cfg();
        post(
            &c,
            "/api/v1/lifeos/goal",
            serde_json::json!({"title": "cheap task", "charge_cost": 0.2, "progress": 0.2}),
            None,
        );
        post(
            &c,
            "/api/v1/lifeos/goal",
            serde_json::json!({"title": "expensive task", "charge_cost": 0.9, "progress": 0.2}),
            None,
        );
        let (status, _) = post(
            &c,
            "/api/v1/lifeos/charge",
            serde_json::json!({"charge": 0.5}),
            None,
        );
        assert_eq!(status, 200);

        let (status, today) = get(&c, "/api/v1/lifeos/today", "", None);
        assert_eq!(status, 200, "{today}");
        assert_eq!(today["charge"], 0.5);
        assert_eq!(today["doable"].as_array().unwrap().len(), 1, "{today}");
        assert_eq!(today["doable"][0]["prompt"], "cheap task");
        assert_eq!(today["deferred"].as_array().unwrap().len(), 1);
        assert_eq!(today["deferred"][0]["prompt"], "expensive task");
        assert!(today["countermeasure"]
            .as_str()
            .unwrap()
            .contains("cheap task"));
    }

    #[test]
    fn without_a_charge_nothing_is_deferred_and_the_number_stays_absent() {
        let (c, _dir) = temp_cfg();
        post(
            &c,
            "/api/v1/lifeos/goal",
            serde_json::json!({"title": "expensive task", "charge_cost": 0.9, "progress": 0.2}),
            None,
        );
        let (_, today) = get(&c, "/api/v1/lifeos/today", "", None);
        assert!(today["charge"].is_null(), "{today}");
        assert_eq!(today["deferred"].as_array().unwrap().len(), 0);
        assert_eq!(today["doable"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn an_out_of_range_charge_is_refused() {
        let (c, _dir) = temp_cfg();
        let (status, body) = post(
            &c,
            "/api/v1/lifeos/charge",
            serde_json::json!({"charge": 1.4}),
            None,
        );
        assert_eq!(status, 400, "{body}");
        assert!(
            body["error"].as_str().unwrap().contains("outside [0, 1]"),
            "{body}"
        );
    }

    #[test]
    fn a_lifeos_progress_is_measured_by_its_author_not_an_anonymous_number() {
        let (c, _dir) = temp_cfg();
        let (_, created) = post(
            &c,
            "/api/v1/lifeos/goal",
            serde_json::json!({"title": "walk daily", "progress": 0.4}),
            None,
        );
        assert_eq!(created["goal"]["progress"], 0.4);
        let id = created["goal"]["id"].as_str().unwrap().to_string();
        let (_, plan) = get(&c, "/api/v1/pdca/plan", "", None);
        let planned = plan["planned"].as_array().unwrap();
        assert_eq!(planned.len(), 1, "{plan}");
        assert_eq!(planned[0]["id"], id.as_str());
    }

    #[test]
    fn health_advertises_capabilities_derived_from_the_route_table() {
        let (c, _dir) = temp_cfg();
        let (status, body) = get(&c, "/health", "", None);
        assert_eq!(status, 200);
        assert_eq!(body["status"], "ok");
        assert_eq!(body["engine"], "physis-next");
        let caps = body["capabilities"].as_array().expect("capabilities");
        let available = routes::ROUTES
            .iter()
            .filter(|r| r.tier == routes::Tier::Now && r.path != "/health")
            .count();
        assert_eq!(
            caps.len(),
            available,
            "capabilities must be the table, not a list"
        );
        // A route the table does not hold must not be advertised.
        assert!(!caps.iter().any(|c| c == "nope"), "{caps:?}");
        assert!(caps.iter().any(|c| c == "machines"), "{caps:?}");
    }

    #[test]
    fn an_empty_board_answers_with_no_dreams_and_a_reason_not_an_error() {
        let (c, _dir) = temp_cfg();
        let (status, body) = post(
            &c,
            "/api/v1/dream/generate",
            serde_json::json!({"count": 3}),
            None,
        );
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["dreams"].as_array().unwrap().len(), 0);
        assert_eq!(body["active"], false);
        assert!(
            body["reason"].as_str().unwrap().contains("no goals"),
            "{body}"
        );
    }

    #[test]
    fn dreams_are_reproducible_and_carry_the_move_they_propose() {
        let (c, _dir) = temp_cfg();
        post(
            &c,
            "/api/v1/goals",
            serde_json::json!({"prompt": "ship the release"}),
            None,
        );
        post(
            &c,
            "/api/v1/goals",
            serde_json::json!({"prompt": "write the notes"}),
            None,
        );
        let (status, first) = post(
            &c,
            "/api/v1/dream/generate",
            serde_json::json!({"count": 4, "force": true}),
            None,
        );
        assert_eq!(status, 200, "{first}");
        let dreams = first["dreams"].as_array().unwrap();
        assert_eq!(dreams.len(), 4);
        assert!(
            dreams[0]["source"].as_str().unwrap().contains("—"),
            "{first}"
        );
        assert!(
            dreams[0]["grade"].is_null(),
            "no grade until a person gives one"
        );

        // Same board, same seed, same dreams.
        let (_, again) = post(
            &c,
            "/api/v1/dream/generate",
            serde_json::json!({"count": 4, "force": true}),
            None,
        );
        assert_eq!(first["dreams"], again["dreams"]);
        assert_eq!(first["seed"], again["seed"]);

        // Another seed is another angle, not the same answer.
        let (_, other) = post(
            &c,
            "/api/v1/dream/generate",
            serde_json::json!({"count": 4, "force": true, "seed": 7}),
            None,
        );
        assert_ne!(first["dreams"], other["dreams"]);
    }

    #[test]
    fn a_goal_waiting_on_a_cycle_suppresses_dreaming_unless_forced() {
        let (c, _dir) = temp_cfg();
        // A goal the operator reports as barely started: measured, below the bar,
        // therefore waiting on a cycle. (Evidence text that echoes the prompt
        // scores ~0.9 by cosine and would read as nearly done — which is why the
        // number is recorded with its method rather than trusted blindly.)
        post(
            &c,
            "/api/v1/lifeos/goal",
            serde_json::json!({"title": "ship the release", "progress": 0.2}),
            None,
        );

        let (status, quiet) = post(
            &c,
            "/api/v1/dream/generate",
            serde_json::json!({"count": 3}),
            None,
        );
        assert_eq!(status, 200);
        assert_eq!(quiet["dreams"].as_array().unwrap().len(), 0, "{quiet}");
        assert!(
            quiet["reason"]
                .as_str()
                .unwrap()
                .contains("waiting on a cycle"),
            "{quiet}"
        );

        let (_, forced) = post(
            &c,
            "/api/v1/dream/generate",
            serde_json::json!({"count": 3, "force": true}),
            None,
        );
        assert_eq!(forced["dreams"].as_array().unwrap().len(), 3, "{forced}");
    }

    #[test]
    fn dreams_are_tenant_scoped_like_the_board_they_come_from() {
        let (c, _dir) = temp_cfg();
        post(
            &c,
            "/api/v1/goals",
            serde_json::json!({"prompt": "anna's goal"}),
            Some("anna"),
        );
        let (_, mine) = post(
            &c,
            "/api/v1/dream/generate",
            serde_json::json!({"force": true}),
            Some("anna"),
        );
        assert!(mine["dreams"].as_array().unwrap()[0]["source"]
            .as_str()
            .unwrap()
            .contains("anna's goal"));
        let (_, theirs) = post(
            &c,
            "/api/v1/dream/generate",
            serde_json::json!({"force": true}),
            Some("bruno"),
        );
        assert_eq!(theirs["dreams"].as_array().unwrap().len(), 0, "{theirs}");
    }

    // ── wiki: parity with the retired engine's one extra capability ──────────

    fn wiki_cfg(dir: &std::path::Path) -> Config {
        Config {
            token: "t".into(),
            scan_root: Some(dir.to_path_buf()),
            data_dir: None,
        }
    }

    fn write_wiki(dir: &std::path::Path) {
        std::fs::write(
            dir.join("deploy.md"),
            "# Deploy\n\nThe deploy pipeline pins the image digest and runs the smoke test.\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("onboarding.md"),
            "# Onboarding\n\nRead the runbook, then ask for access to the registry.\n",
        )
        .unwrap();
        std::fs::write(dir.join("notes.txt"), "deploy deploy deploy").unwrap();
    }

    #[test]
    fn wiki_search_ranks_the_document_that_answers_the_query() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_wiki(dir.path());
        let c = wiki_cfg(dir.path());
        let r = handle_with(
            &c,
            "POST",
            "/api/v1/wiki/search",
            "",
            Some(&serde_json::json!({"query": "deploy smoke test"}).to_string()),
            Some("t"),
            None,
        );
        assert_eq!(r.status, 200, "{}", r.body);
        let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(body["results"][0]["path"], "deploy.md", "{body}");
        assert!(body["results"][0]["description"]
            .as_str()
            .unwrap()
            .contains("deploy pipeline"));
        // Only markdown is searched: a .txt file in the same tree is not a document.
        assert_eq!(body["documents"], 2, "{body}");
    }

    #[test]
    fn wiki_search_without_a_query_is_refused_and_outside_the_root_is_403() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_wiki(dir.path());
        let c = wiki_cfg(dir.path());
        let empty = handle_with(
            &c,
            "POST",
            "/api/v1/wiki/search",
            "",
            Some("{}"),
            Some("t"),
            None,
        );
        assert_eq!(empty.status, 400);

        let outside = handle_with(
            &c,
            "POST",
            "/api/v1/wiki/search",
            "",
            Some(&serde_json::json!({"query": "x", "wiki_root": "/etc"}).to_string()),
            Some("t"),
            None,
        );
        assert_eq!(outside.status, 403, "{}", outside.body);
        assert!(outside.body.contains("scan root"));
    }

    #[test]
    fn wiki_without_a_scan_root_says_how_to_configure_it() {
        let c = Config {
            token: "t".into(),
            scan_root: None,
            data_dir: None,
        };
        let r = handle_with(
            &c,
            "POST",
            "/api/v1/wiki/index",
            "",
            Some("{}"),
            Some("t"),
            None,
        );
        assert_eq!(r.status, 503);
        assert!(r.body.contains("--scan-root"), "{}", r.body);
    }

    #[test]
    fn wiki_index_reports_what_would_be_searched_and_persists_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_wiki(dir.path());
        let c = wiki_cfg(dir.path());
        let r = handle_with(
            &c,
            "POST",
            "/api/v1/wiki/index",
            "",
            Some("{}"),
            Some("t"),
            None,
        );
        assert_eq!(r.status, 200);
        let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(body["documents"], 2);
        assert_eq!(body["indexed"], false);
        assert!(body["tokens"].as_u64().unwrap() > 0);
        // Nothing was written next to the wiki: the index is derived, always.
        let created: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| !matches!(n.as_str(), "deploy.md" | "onboarding.md" | "notes.txt"))
            .collect();
        assert!(created.is_empty(), "wrote {created:?}");
    }
}
