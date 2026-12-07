//! The concept lens: one object read through its intended use, what that reading
//! excluded, and what the machine can actually verify about it.
//!
//! Three properties these arms must keep, because they are what a lens can lie
//! about:
//! - the shown and excluded counts are always reported together;
//! - every exclusion carries a reason;
//! - `PROVED` appears only when a checker produced it.

use serde_json::{json, Value};

use super::super::{n, s, ToolDef};
use crate::schema::{Access, ErrorCode, ToolOutcome};
use physis_kernel::Observation;
use physis_runtime::facade::LensService;

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> ToolOutcome {
    match name {
        "physis.lens.focus" => {
            let id = s(args, "id");
            if id.trim().is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "id is required (e.g. symbol:src/lib.rs::run)".to_string(),
                    Some("pass the entity id to focus, or call physis.search first"),
                );
            }
            let role = s(args, "role");
            let limit = n(args, "limit", 0);
            let lens = rt.lens(&id, &role, limit);
            let mut text = format!(
                "{} · use={} · {} shown / {} excluded / {} incident",
                lens.center.id.0,
                lens.role.label(),
                lens.counts.shown,
                lens.counts.excluded,
                lens.counts.incident
            );
            // The console's lens title carries the shared focus: a terminal
            // reader sees what the workbench is looking at without asking a
            // second question. Absent focus adds nothing (an empty bracket is
            // noise, not information).
            let shared = latest_focus(rt);
            if let Some(focus) = &shared {
                text.push_str(&format!(
                    " · shared focus {} (from {})",
                    focus.subject,
                    focus.get("surface").unwrap_or("unknown")
                ));
            }
            ToolOutcome::ok(
                json!({
                    "id": lens.center.id.0,
                    "label": lens.center.label,
                    "role": lens.role.label(),
                    "ambiguous": lens.ambiguous_center,
                    "counts": lens.counts,
                    "shown": lens.shown,
                    "excluded": lens.excluded,
                    "shared_focus": shared.map(|f| json!({
                        "id": f.subject,
                        "surface": f.get("surface"),
                        "seq": f.seq,
                    })),
                }),
                text,
            )
        }
        "physis.lens.history" => {
            let concept = s(args, "concept");
            if concept.trim().is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "concept is required".to_string(),
                    Some("pass the term whose use should be traced across passages"),
                );
            }
            let history = rt.concept_history(&concept);
            let limit = n(args, "limit", 20);
            let steps: Vec<_> = history.steps.iter().take(limit).collect();
            let text = format!(
                "{} · {} passage(s) of {} document(s) · {} change(s) · {} contradiction(s)",
                history.concept,
                history.steps.len(),
                history.documents_scanned,
                history.steps.iter().filter(|s| s.delta.is_some()).count(),
                history.contradictions
            );
            ToolOutcome::ok(
                json!({
                    "concept": history.concept,
                    "documents_scanned": history.documents_scanned,
                    "contradictions": history.contradictions,
                    "changed": history.changed(),
                    "passages": history.steps.len(),
                    "steps": steps,
                }),
                text,
            )
        }
        "physis.lens.verify" => {
            let id = s(args, "id");
            let v = rt.verify(&id);
            let text = format!("{} · {}", v.symbol, status_text(v.status));
            ToolOutcome::ok(
                json!({
                    "id": v.symbol,
                    "status": status_text(v.status),
                    "legs": v.legs,
                    "verification": v.verification,
                }),
                text,
            )
        }
        "physis.viewspec" => {
            // WE2: the server, not the page, compiles the spec. The tool is
            // read-only: it compiles a view and reports either the rendered
            // spec or the registry's refusals verbatim - a refusal is a
            // verdict, not an error.
            let focus = s(args, "focus");
            let role = s(args, "lens");
            let components: Vec<String> = args
                .get("components")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let actions: Vec<String> = args
                .get("actions")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|a| a.as_str())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_else(|| vec!["inspect".to_string()]);
            // The retraction analysis is optional: without a range the view
            // classifies nothing as lost, which is the honest empty answer.
            let analysis = match args.get("retract").and_then(Value::as_str) {
                Some(range) => {
                    let (from, to) = match parse_retract_range(range) {
                        Some(pair) => pair,
                        None => {
                            return ToolOutcome::err_code(
                                ErrorCode::InvalidArgument,
                                format!("retract must be `N` or `N..=M` (u64s), got: {range}"),
                                Some("the range selects the observations classified as retracted"),
                            );
                        }
                    };
                    let request = physis_runtime::retraction::RetractionRequest {
                        from,
                        to,
                        digest: String::new(),
                        claims: Vec::new(),
                        reason: String::new(),
                        walk: None,
                        casefile: args
                            .get("casefile")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        authorized_by: String::new(),
                    };
                    match rt.retraction_preview(&request) {
                        Ok(a) => a,
                        Err(e) => {
                            return ToolOutcome::err(format!("retraction analysis failed: {e}"))
                        }
                    }
                }
                None => physis_query::tms::RetractionAnalysis::empty(0, 0),
            };
            match rt.viewspec(&focus, &role, &components, &actions, &analysis) {
                Ok(spec) => {
                    let rendered = spec.render().join(
                        "
",
                    );
                    let structured = serde_json::to_value(&spec).unwrap_or_default();
                    ToolOutcome::ok(structured, rendered)
                }
                Err(physis_runtime::facade::ViewspecError::BadLens(lens)) => ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    format!("unknown lens: {lens}"),
                    Some("lens is one of structure|dataflow|history|evidence|behaviour"),
                ),
                Err(physis_runtime::facade::ViewspecError::Refusals(refusals)) => {
                    let labels: Vec<String> = refusals.iter().map(|r| r.label()).collect();
                    let text = format!("viewspec refused: {}", labels.join("; "));
                    ToolOutcome::ok(json!({"refused": true, "refusals": labels}), text)
                }
            }
        }
        "physis.viewspec.save" => {
            // W4: persist an edited ViewSpec as a world observation, so the
            // workbench re-renders from the world, not from widget state. The
            // spec is validated (compiled) before anything is written.
            let id = s(args, "id");
            let id = id.trim();
            if id.is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "id is required".to_string(),
                    Some("a viewspec id names the saved view, e.g. `evidence-workbench`"),
                );
            }
            let focus = s(args, "focus");
            let lens = s(args, "lens");
            let layout = {
                let l = s(args, "layout");
                if l.trim().is_empty() {
                    "investigation".to_string()
                } else {
                    l.trim().to_string()
                }
            };
            let components: Vec<String> = args
                .get("components")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let actions: Vec<String> = args
                .get("actions")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_else(|| vec!["inspect".to_string()]);
            let actor = {
                let a = s(args, "actor");
                if a.trim().is_empty() {
                    "operator".to_string()
                } else {
                    a.trim().to_string()
                }
            };
            let Some(role) = physis_projection::UseRole::parse(&lens) else {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    format!("unknown lens: {lens}"),
                    Some("lens is one of structure|dataflow|history|evidence|behaviour"),
                );
            };
            let comp: Vec<&str> = components.iter().map(String::as_str).collect();
            let act: Vec<&str> = actions.iter().map(String::as_str).collect();
            let analysis = physis_query::tms::RetractionAnalysis::empty(0, 0);
            let spec = match physis_projection::compile_named_with_layout(
                &rt.snap, &analysis, &focus, role, &comp, &act, &layout,
            ) {
                Ok(spec) => spec,
                Err(refusals) => {
                    let labels: Vec<String> = refusals.iter().map(|r| r.label()).collect();
                    return ToolOutcome::ok(
                        json!({"refused": true, "refusals": labels}),
                        format!("viewspec refused: {}", labels.join("; ")),
                    );
                }
            };
            let body = serde_json::to_string(&json!({
                "focus": spec.focus,
                "lens": spec.role,
                "layout": spec.layout,
                "components": spec.components,
                "actions": spec.actions,
            }))
            .unwrap_or_default();
            let obs = Observation::new("mcp", format!("viewspec:{id}"))
                .with_body(body)
                .by(format!("mcp:{actor}"))
                .prop("actor", actor);
            match physis_store::append_observation(&physis_store::StorePaths::for_tree(root), obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    ToolOutcome::ok(
                        json!({
                            "id": id,
                            "saved_seq": saved.seq,
                            "layout": spec.layout,
                            "rendered": spec.render(),
                        }),
                        format!(
                            "saved viewspec `{id}` as #{} · layout={}",
                            saved.seq, spec.layout
                        ),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }
        "physis.viewspec.load" => {
            // Recompile the stored spec against the current world: the edit is
            // the stored layout/role/components, the counts are read fresh.
            let id = s(args, "id");
            let id = id.trim();
            if id.is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "id is required".to_string(),
                    None,
                );
            }
            let subject = format!("viewspec:{id}");
            let found = rt
                .snap
                .observations
                .iter()
                .filter(|o| o.subject == subject)
                .max_by_key(|o| o.seq)
                .cloned();
            let Some(obs) = found else {
                return ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no saved viewspec `{id}`"),
                    Some("save one first with physis.viewspec.save"),
                );
            };
            let parsed: Value = match serde_json::from_str(&obs.body) {
                Ok(v) => v,
                Err(e) => {
                    return ToolOutcome::err(format!("saved viewspec `{id}` is corrupt: {e}"))
                }
            };
            let focus = parsed
                .get("focus")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let lens = parsed
                .get("lens")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let layout = parsed
                .get("layout")
                .and_then(Value::as_str)
                .unwrap_or("investigation")
                .to_string();
            let components: Vec<String> = parsed
                .get("components")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let actions: Vec<String> = parsed
                .get("actions")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let Some(role) = physis_projection::UseRole::parse(&lens) else {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    format!("saved lens is not valid: {lens}"),
                    None,
                );
            };
            let comp: Vec<&str> = components.iter().map(String::as_str).collect();
            let act: Vec<&str> = actions.iter().map(String::as_str).collect();
            let analysis = physis_query::tms::RetractionAnalysis::empty(0, 0);
            match physis_projection::compile_named_with_layout(
                &rt.snap, &analysis, &focus, role, &comp, &act, &layout,
            ) {
                Ok(spec) => {
                    let structured = json!({
                        "id": id,
                        "saved_seq": obs.seq,
                        "saved_at": obs.at.to_rfc3339(),
                        "actor": obs.get("actor"),
                        "spec": spec,
                    });
                    ToolOutcome::ok(structured, spec.render().join("\n"))
                }
                Err(refusals) => {
                    let labels: Vec<String> = refusals.iter().map(|r| r.label()).collect();
                    ToolOutcome::ok(
                        json!({"refused": true, "refusals": labels, "saved_seq": obs.seq}),
                        format!("viewspec refused: {}", labels.join("; ")),
                    )
                }
            }
        }
        "physis.workspace.save" => {
            // W4 document: the pane tree is a world object, so the workbench
            // edits it and the native GUI mounts it after a restart. The spec
            // is parsed and validated against the native-GUI view registry
            // before anything is written; a refusal writes nothing.
            let id = s(args, "id");
            let id = id.trim();
            if id.is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "id is required".to_string(),
                    Some("a workspace id names the saved arrangement, e.g. `evidence-workbench`"),
                );
            }
            let document = s(args, "document");
            if document.trim().is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "document is required".to_string(),
                    Some("send the WorkspaceSpec JSON the editor holds"),
                );
            }
            let mut spec = match physis_projection::WorkspaceSpec::parse(&document) {
                Ok(spec) => spec,
                Err(e) => return ToolOutcome::err(format!("workspace refused: {e}")),
            };
            // The id in the document is the id it is saved under: two names for
            // one arrangement would let a load return a different document.
            if spec.id.trim() != id {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    format!("document id `{}` does not match `{id}`", spec.id),
                    Some("the document's `id` field must equal the save id"),
                );
            }
            if let Err(refusals) = spec.validate(&physis_projection::NATIVE_GUI_VIEWS) {
                let labels: Vec<String> = refusals.iter().map(|r| r.label()).collect();
                return ToolOutcome::ok(
                    json!({"refused": true, "refusals": labels}),
                    format!("workspace refused: {}", labels.join("; ")),
                );
            }
            spec.title = {
                let t = s(args, "title");
                if t.trim().is_empty() {
                    spec.title.clone()
                } else {
                    t.trim().to_string()
                }
            };
            let actor = {
                let a = s(args, "actor");
                if a.trim().is_empty() {
                    "operator".to_string()
                } else {
                    a.trim().to_string()
                }
            };
            let body = spec.to_json();
            let obs = Observation::new("mcp", format!("workspace:{id}"))
                .with_body(body)
                .by(format!("mcp:{actor}"))
                .prop("actor", actor);
            match physis_store::append_observation(&physis_store::StorePaths::for_tree(root), obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    ToolOutcome::ok(
                        json!({
                            "id": id,
                            "saved_seq": saved.seq,
                            "title": spec.title,
                            "panes": spec.pane_count(),
                            "views": spec.pane_views(),
                            "document": spec,
                        }),
                        format!(
                            "saved workspace `{id}` as #{} · {} panes",
                            saved.seq,
                            spec.pane_count()
                        ),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }
        "physis.workspace.load" => {
            // The stored document is the arrangement; the focus is resolved
            // against the current selection, never replayed from the save.
            let id = s(args, "id");
            let id = id.trim();
            if id.is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "id is required".to_string(),
                    None,
                );
            }
            let subject = format!("workspace:{id}");
            let found = rt
                .snap
                .observations
                .iter()
                .filter(|o| o.subject == subject)
                .max_by_key(|o| o.seq)
                .cloned();
            let Some(obs) = found else {
                return ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("no saved workspace `{id}`"),
                    Some("save one first with physis.workspace.save"),
                );
            };
            let spec = match physis_projection::WorkspaceSpec::parse(&obs.body) {
                Ok(spec) => spec,
                Err(e) => {
                    return ToolOutcome::err(format!("saved workspace `{id}` is corrupt: {e}"))
                }
            };
            if let Err(refusals) = spec.validate(&physis_projection::NATIVE_GUI_VIEWS) {
                let labels: Vec<String> = refusals.iter().map(|r| r.label()).collect();
                return ToolOutcome::ok(
                    json!({"refused": true, "refusals": labels, "saved_seq": obs.seq}),
                    format!("workspace refused: {}", labels.join("; ")),
                );
            }
            let selection = args
                .get("selection")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<String>>()
                })
                .unwrap_or_default();
            let instance = physis_projection::WorkspaceInstance::restore(
                &spec,
                selection,
                None,
                rt.snap.revision.clone(),
            );
            let focus = instance.resolve_focus(&spec);
            let text = format!(
                "workspace `{id}` (#{}) · {} panes · focus {}",
                obs.seq,
                spec.pane_count(),
                focus.label()
            );
            ToolOutcome::ok(
                json!({
                    "id": id,
                    "saved_seq": obs.seq,
                    "saved_at": obs.at.to_rfc3339(),
                    "actor": obs.get("actor"),
                    "document": spec,
                    "views": spec.pane_views(),
                    "focus": focus,
                }),
                text,
            )
        }
        "physis.focus.set" => {
            // Workspace contract, slice 1: focus is a world event, not
            // per-surface state. The surface that sets it writes one
            // observation *about the object*; every other surface reads the
            // same latest event instead of keeping its own idea of focus.
            let id = s(args, "id");
            let id = id.trim();
            if id.is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "id is required".to_string(),
                    Some("pass the canonical object id to focus, e.g. file:src/lib.rs"),
                );
            }
            let surface = match focus_surface(&s(args, "surface")) {
                Ok(surface) => surface,
                Err(message) => {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        message,
                        Some("name the surface setting the focus, e.g. workbench"),
                    )
                }
            };
            let actor = {
                let a = s(args, "actor");
                if a.trim().is_empty() {
                    "operator".to_string()
                } else {
                    a.trim().to_string()
                }
            };
            let obs = Observation::new("focus", id)
                .by(format!("mcp:{actor}"))
                .prop("surface", surface.clone())
                .prop("actor", actor.clone());
            match physis_store::append_observation(&physis_store::StorePaths::for_tree(root), obs) {
                Ok(saved) => {
                    std::sync::Arc::make_mut(&mut rt.snap)
                        .observations
                        .push(saved.clone());
                    let known = rt.snap.entities.contains_key(id);
                    let ambiguous = rt.snap.ambiguous_symbols.contains(id);
                    // The world may not know the id (a stale snapshot, or a
                    // tree never observed). The focus is still the operator's
                    // act; it is recorded, and reported as unverified — never
                    // silently dropped and never dressed up as a known object.
                    let note = if ambiguous {
                        " · merged id: several definitions collapsed into it"
                    } else if known {
                        ""
                    } else {
                        " · unverified: the world does not know this id"
                    };
                    ToolOutcome::ok(
                        json!({
                            "id": id,
                            "surface": surface,
                            "actor": actor,
                            "seq": saved.seq,
                            "at": saved.at.to_rfc3339(),
                            "known": known,
                            "ambiguous": ambiguous,
                        }),
                        format!("focus → {id} (from {surface}, #{}){note}", saved.seq),
                    )
                }
                Err(e) => ToolOutcome::err(format!("append failed: {e}")),
            }
        }
        "physis.actions.here" => {
            // Workspace contract, deliverable 3: the interface explains itself.
            // Every action is an existing tool, and every verdict is derived
            // from what the world holds — not from a wish-list. `changes` says
            // what running it would write, so nothing mutating is offered as if
            // it were free.
            let id = s(args, "id");
            let id = id.trim();
            if id.is_empty() {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "id is required".to_string(),
                    Some("pass the object id you are looking at, or call physis.focus.current"),
                );
            }
            let known = rt.snap.entities.contains_key(id);
            let ambiguous = rt.snap.ambiguous_symbols.contains(id);
            let kind = rt
                .snap
                .entities
                .get(id)
                .map(|e| e.kind.clone())
                .unwrap_or_default();
            let observations = rt
                .snap
                .observations
                .iter()
                .filter(|o| o.subject == id)
                .count();
            let unknown = "the world does not know this id (unverified)";
            let merged = "merged id: several definitions folded into one";
            // Clearance is a second, independent verdict: what the world holds
            // is not what this caller may see. The transport already refuses a
            // below-world actor (403) and withholds a classified object, so an
            // action that would be refused must not read as available either.
            let actor = crate::transport::current_actor();
            let actor_rank = actor.as_ref().map(|(_, rank)| *rank);
            let actor_level = actor_rank.map(crate::transport::level_for_rank);
            let world_rank = crate::transport::required_http_clearance(rt);
            let object_class = rt.snap.class_of(id);
            let withheld = match (actor_rank, object_class) {
                (Some(rank), Some(class)) => class > rank,
                _ => false,
            };
            let below_world = actor_rank.is_some_and(|rank| world_rank > rank);
            let object_level = object_class.map(crate::transport::level_for_rank);
            // A below-world caller now reaches this tool (it is in the
            // partial-read set) so the panel can explain the refusal instead of
            // showing "HTTP 403". Explaining must not disclose: when the world
            // is above the caller, none of this receipt's world-derived facts
            // is reported — not existence, not kind, not the observation count,
            // not the object's class. What remains is static tool metadata
            // (`title`, `tool`, `changes`, `mutates`), the caller's own
            // clearance, and the reason all of it is withheld. The world-level
            // reason wins over the object-level one, so the answer stays
            // identical for every id the caller names.
            let redacted = below_world;
            let fact = |value: bool| if redacted { None } else { Some(value) };
            let clearance_refusal = if below_world {
                Some(format!(
                    "clearance: your clearance {} does not cover this world ({})",
                    actor_level.unwrap_or("none"),
                    crate::transport::level_for_rank(world_rank)
                ))
            } else if withheld {
                Some(format!(
                    "clearance: this object is classified {} and your clearance is {}",
                    object_level.unwrap_or("unknown"),
                    actor_level.unwrap_or("none")
                ))
            } else {
                None
            };
            let mut actions: Vec<Value> = Vec::new();
            let mut push = |action: &str,
                            title: &str,
                            tool: &str,
                            available: Option<bool>,
                            why: String,
                            changes: &str,
                            mutates: bool| {
                // A classified object withholds its read tools; a below-world
                // actor is refused every tool outside the partial-read set.
                let permitted =
                    !withheld && (!below_world || crate::transport::partial_read_tool(tool));
                let why_not = if permitted {
                    None
                } else {
                    // `clearance_refusal` is set whenever either gate is closed;
                    // the fallback names the tool rather than claiming nothing.
                    Some(clearance_refusal.clone().unwrap_or_else(|| {
                        format!(
                            "{} is refused for clearance {}",
                            tool,
                            actor_level.unwrap_or("none")
                        )
                    }))
                };
                actions.push(json!({
                    "id": action,
                    "title": title,
                    "tool": tool,
                    "available": available,
                    "permitted": permitted,
                    "usable": available == Some(true) && permitted,
                    // The world-derived sentence is the one that has to go:
                    // "the world holds this id" is a fact about a world the
                    // caller cannot read.
                    "why": if redacted {
                        "not reported: the world is above your clearance".to_string()
                    } else {
                        why
                    },
                    "why_not": why_not,
                    "changes": changes,
                    "mutates": mutates,
                }));
            };
            push(
                "inspect",
                "Inspect this object",
                "physis.object.inspect",
                fact(known),
                if known {
                    "the world holds this id".to_string()
                } else {
                    unknown.to_string()
                },
                "nothing (reads the object)",
                false,
            );
            push(
                "lens",
                "Read it through a use",
                "physis.lens.focus",
                fact(known && !ambiguous),
                if !known {
                    unknown.to_string()
                } else if ambiguous {
                    format!("{merged}, so a lens would read one of them as the object")
                } else {
                    "the world holds this id and it names one object".to_string()
                },
                "nothing (reads, and reports what it excludes)",
                false,
            );
            push(
                "verify",
                "Check what is proved about it",
                "physis.lens.verify",
                fact(known && !ambiguous && kind == "symbol"),
                if !known {
                    unknown.to_string()
                } else if ambiguous {
                    format!("{merged}; a merged symbol cannot be certified")
                } else if kind != "symbol" {
                    format!("verification is defined for symbols; this id is a {kind}")
                } else {
                    "a symbol the checker can report leg by leg".to_string()
                },
                "nothing (reads recorded verification)",
                false,
            );
            push(
                "history",
                "Read what was observed about it",
                "physis.history",
                fact(observations > 0),
                if observations > 0 {
                    format!("{observations} observation(s) name this id")
                } else {
                    "no observation names this id".to_string()
                },
                "nothing (reads the log)",
                false,
            );
            push(
                "focus",
                "Focus it for every surface",
                "physis.focus.set",
                fact(true),
                "focusing is an act, not a claim about the object".to_string(),
                "one focus observation",
                true,
            );
            push(
                "observe",
                "Re-observe the tree",
                "physis.observe",
                fact(true),
                "observation is always possible; what it finds is not promised".to_string(),
                "appends observations and can change the world",
                true,
            );
            let available = actions.iter().filter(|a| a["available"] == true).count();
            let usable = actions.iter().filter(|a| a["usable"] == true).count();
            let withheld_count = actions.iter().filter(|a| a["permitted"] == false).count();
            let text = if redacted {
                format!(
                    "{id} · {withheld_count} action(s) withheld by clearance: your clearance {} does not cover this world, so nothing about this id was read",
                    actor_level.unwrap_or("none")
                )
            } else {
                format!(
                    "{id} · {available} of {} action(s) available{}{}{}",
                    actions.len(),
                    if known {
                        ""
                    } else {
                        " · unverified: unknown id"
                    },
                    if ambiguous { " · merged id" } else { "" },
                    if withheld_count > 0 {
                        format!(" · {withheld_count} withheld by clearance")
                    } else {
                        String::new()
                    }
                )
            };
            ToolOutcome::ok(
                json!({
                    "id": id,
                    "known": fact(known),
                    "ambiguous": fact(ambiguous),
                    "kind": if redacted { None } else { Some(kind.clone()) },
                    "observations": if redacted { None } else { Some(observations) },
                    "available": available,
                    "usable": usable,
                    "actor_clearance": actor_level,
                    "object_class": if redacted { None } else { object_level },
                    "actions": actions,
                }),
                text,
            )
        }
        "physis.focus.current" => {
            // Read-only: the latest focus event from any surface. No focus is
            // an honest absent, not an error and not an invented id.
            let latest = latest_focus(rt);
            let Some(obs) = latest else {
                return ToolOutcome::ok(
                    json!({"focus": null}),
                    "no focus is set: no surface has focused an object in this world".to_string(),
                );
            };
            let known = rt.snap.entities.contains_key(&obs.subject);
            let ambiguous = rt.snap.ambiguous_symbols.contains(&obs.subject);
            let surface = obs.get("surface").unwrap_or("unknown").to_string();
            let note = if ambiguous {
                " · merged id"
            } else if known {
                ""
            } else {
                " · unverified: the world does not know this id"
            };
            ToolOutcome::ok(
                json!({
                    "focus": {
                        "id": obs.subject,
                        "surface": surface,
                        "actor": obs.get("actor"),
                        "seq": obs.seq,
                        "at": obs.at.to_rfc3339(),
                        "known": known,
                        "ambiguous": ambiguous,
                    }
                }),
                format!(
                    "focus → {} (from {surface}, #{}){note}",
                    obs.subject, obs.seq
                ),
            )
        }
        _ => ToolOutcome::err_code(
            crate::schema::ErrorCode::NotFound,
            format!("unknown tool: {name}"),
            Some("this is a server bug: the arm is missing"),
        ),
    }
}

/// `N` or `N..=M` (the `=` of `N..=M` is tolerated, same as the CLI).
fn parse_retract_range(range: &str) -> Option<(u64, u64)> {
    let t = range.trim().trim_start_matches('=');
    match t.split_once("..") {
        Some((a, b)) => Some((a.trim().parse().ok()?, b.trim().parse().ok()?)),
        None => {
            let n = t.parse().ok()?;
            Some((n, n))
        }
    }
}

/// The badge word. Mirrors `physis_projection::status_word` without naming the
/// crate, so the MCP surface stays behind the facade.
fn status_text(s: physis_kernel::ProofStatus) -> &'static str {
    match s {
        physis_kernel::ProofStatus::Observed => "OBSERVED",
        physis_kernel::ProofStatus::Tested => "TESTED",
        physis_kernel::ProofStatus::Bounded => "BOUNDED",
        physis_kernel::ProofStatus::Proved => "PROVED",
        physis_kernel::ProofStatus::Refuted => "REFUTED",
        physis_kernel::ProofStatus::Unmodeled => "UNMODELED",
        physis_kernel::ProofStatus::Unverifiable => "UNVERIFIABLE",
    }
}

pub(crate) fn handles(name: &str) -> bool {
    matches!(
        name,
        "physis.lens.focus"
            | "physis.lens.history"
            | "physis.lens.verify"
            | "physis.viewspec"
            | "physis.viewspec.save"
            | "physis.viewspec.load"
            | "physis.workspace.save"
            | "physis.workspace.load"
            | "physis.focus.set"
            | "physis.focus.current"
            | "physis.actions.here"
    )
}

/// The latest focus event from any surface, if one exists. Everything that
/// reads focus goes through here so "what is focused" has one definition.
fn latest_focus(rt: &physis_runtime::Runtime) -> Option<Observation> {
    rt.snap
        .observations
        .iter()
        .filter(|o| o.source.0 == "focus")
        .max_by_key(|o| o.seq)
        .cloned()
}

/// The surface names are a small closed vocabulary: a focus event whose origin
/// cannot be named cannot be audited later, so an empty or odd surface is a
/// refusal rather than a default.
fn focus_surface(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Err("surface is required".to_string());
    }
    let surface = raw.trim().to_ascii_lowercase();
    if surface.len() > 32 || surface.chars().any(|c| c.is_control()) {
        return Err(format!("surface must be 1..=32 characters, got {raw:?}"));
    }
    Ok(surface)
}

/// The catalogue entries. `limit` is explicit everywhere because a lens that
/// silently truncates rows is the failure mode this surface exists to avoid.
pub fn definitions() -> Vec<ToolDef> {
    let focus = ToolDef {
        name: "physis.lens.focus",
        description: "read one concept through an intended use (structure|dataflow|history|evidence|behaviour) and report what was shown AND what was excluded, with a reason per exclusion. Nothing is deleted: shown + excluded == incident. An ambiguous (merged) id shows nothing and says so.",
        access: Access::ReadOnly,
        schema: json!({"type":"object","properties":{
            "id":{"type":"string"},
            "role":{"type":"string","enum":["structure","dataflow","history","evidence","behaviour"]},
            "limit":{"type":"integer","minimum":0,"maximum":500}},
            "required":["id"],"additionalProperties":false}),
        area: "lens",
    };
    let history = ToolDef {
        name: "physis.lens.history",
        description: "trace how one term is used across the document passages already in the world: passages in observation order, the delta between consecutive uses (lexical, polarity, scope, modality, quantity, entities), and the count of polarity contradictions. Lexical, not inferred meaning.",
        access: Access::ReadOnly,
        schema: json!({"type":"object","properties":{
            "concept":{"type":"string"},
            "limit":{"type":"integer","minimum":1,"maximum":200}},
            "required":["concept"],"additionalProperties":false}),
        area: "lens",
    };
    let verify = ToolDef {
        name: "physis.lens.verify",
        description: "what is actually known about one symbol, leg by leg: observed definition, resolved structure, modelled signature, formal analysis, modelled behaviour, Lean bridge. PROVED requires a checker result; a declaration-only, merged or out-of-fragment symbol is UNMODELED with the reason quoted.",
        access: Access::ReadOnly,
        schema: json!({"type":"object","properties":{
            "id":{"type":"string"}},
            "required":["id"],"additionalProperties":false}),
        area: "lens",
    };
    let viewspec = ToolDef {
        name: "physis.viewspec",
        description: "compile a ViewSpec server-side: focus id, lens (structure|dataflow|history|evidence|behaviour), the declared components and actions. The registry validates the whole spec and every refusal comes back (unknown component, unpermitted action, role not declared, no focus) - never just the first. With `retract` (N or N..=M, optional casefile) the view classifies claims against that retraction. Read-only: nothing is written.",
        access: Access::ReadOnly,
        schema: json!({"type":"object","properties":{
            "focus":{"type":"string"},
            "lens":{"type":"string","enum":["structure","dataflow","history","evidence","behaviour"]},
            "components":{"type":"array","items":{"type":"string"}},
            "actions":{"type":"array","items":{"type":"string"}},
            "retract":{"type":"string"},
            "casefile":{"type":"string"}},
            "required":["focus","lens"],"additionalProperties":false}),
        area: "lens",
    };
    let save = ToolDef {
        name: "physis.viewspec.save",
        description: "W4 round-trip: persist an edited ViewSpec as a world observation (`viewspec:<id>`) with provenance. The spec is compiled (and therefore validated) before the write; `layout` is the field the workbench can edit. Re-load with physis.viewspec.load, which recompiles the stored fields against the current world instead of replaying cached widget state.",
        access: Access::Mutating,
        schema: json!({"type":"object","properties":{
            "id":{"type":"string"},
            "focus":{"type":"string"},
            "lens":{"type":"string","enum":["structure","dataflow","history","evidence","behaviour"]},
            "layout":{"type":"string"},
            "components":{"type":"array","items":{"type":"string"}},
            "actions":{"type":"array","items":{"type":"string"}},
            "actor":{"type":"string"}},
            "required":["id","focus","lens"],"additionalProperties":false}),
        area: "lens",
    };
    let load = ToolDef {
        name: "physis.viewspec.load",
        description: "load a saved ViewSpec by id and recompile it from the world: the stored focus/lens/layout/components/actions are the edit, the counts and claims are read fresh. Returns provenance (saved_seq, saved_at, actor). Read-only.",
        access: Access::ReadOnly,
        schema: json!({"type":"object","properties":{
            "id":{"type":"string"}},
            "required":["id"],"additionalProperties":false}),
        area: "lens",
    };
    let workspace_save = ToolDef {
        name: "physis.workspace.save",
        description: "W4 document: persist a WorkspaceSpec pane tree as a world observation (`workspace:<id>`). The document is parsed and validated against the native-GUI view registry before the write; a refusal writes nothing, and the document's `id` must equal the save id. Reload with physis.workspace.load — the saved document is the arrangement, the focus is resolved against the live selection.",
        access: Access::Mutating,
        schema: json!({"type":"object","properties":{
            "id":{"type":"string"},
            "document":{"type":"string"},
            "title":{"type":"string"},
            "actor":{"type":"string"}},
            "required":["id","document"],"additionalProperties":false}),
        area: "lens",
    };
    let workspace_load = ToolDef {
        name: "physis.workspace.load",
        description: "load a saved WorkspaceSpec by id: returns the document, its pane views in tree order and the focus resolved from the supplied `selection` (first id, per current_selection). No selection is UNVERIFIABLE, never a fabricated focus. Read-only.",
        access: Access::ReadOnly,
        schema: json!({"type":"object","properties":{
            "id":{"type":"string"},
            "selection":{"type":"array","items":{"type":"string"}}},
            "required":["id"],"additionalProperties":false}),
        area: "lens",
    };
    let focus_set = ToolDef {
        name: "physis.focus.set",
        description: "workspace contract: focus an object as a world event. Writes one observation about the object carrying the surface that focused it, so every other surface reads the same focus instead of keeping its own. An id the world does not know is still recorded and reported `known: false` (unverified), never dropped. Mutating: one append.",
        access: Access::Mutating,
        schema: json!({"type":"object","properties":{
            "id":{"type":"string"},
            "surface":{"type":"string"},
            "actor":{"type":"string"}},
            "required":["id","surface"],"additionalProperties":false}),
        area: "lens",
    };
    let focus_current = ToolDef {
        name: "physis.focus.current",
        description: "read the shared focus: the latest focus event from any surface, with its id, the surface that set it and provenance. No focus yet is an honest absent (`focus: null`), not an error; an id the world does not know is reported `known: false`. Read-only.",
        access: Access::ReadOnly,
        schema: json!({"type":"object","properties":{},"additionalProperties":false}),
        area: "lens",
    };
    let actions_here = ToolDef {
        name: "physis.actions.here",
        description: "what can I do here: enumerate the actions that apply to one object, each with whether it is available, why (derived from what the world holds — known/unknown, merged, kind, observations naming it) and what running it would change. Mutating actions are marked so a surface previews them. Read-only: it describes, it does not act.",
        access: Access::ReadOnly,
        schema: json!({"type":"object","properties":{
            "id":{"type":"string"}},
            "required":["id"],"additionalProperties":false}),
        area: "lens",
    };
    vec![
        focus,
        history,
        verify,
        viewspec,
        save,
        load,
        workspace_save,
        workspace_load,
        focus_set,
        focus_current,
        actions_here,
    ]
}
