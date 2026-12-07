//! Structural and semantic change detection between revisions.
//!
//! One arm of the MCP dispatcher, split out of `tools.rs` by area so the
//! catalogue taxonomy and the code layout agree. Every arm below is the
//! same code it was before the split; only the location changed.
//!
//! Returns `None` for names outside this area so the caller can keep
//! routing; the dispatcher owns the unknown-tool error.

use serde_json::json;
use serde_json::Value;

use super::super::{paginate, paging_args, rows_tool_strings, s};
use crate::schema::{ErrorCode, ToolOutcome};

pub(crate) fn dispatch(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    name: &str,
    args: &serde_json::Value,
) -> crate::schema::ToolOutcome {
    // `handles` gated the call; the `_` arm is unreachable but keeps the match total.
    match name {
        "physis.diff" => match physis_agent::diff(rt, &s(args, "from"), &s(args, "to")) {
            Ok(r) => {
                rows_tool_strings(json!({"from": s(args,"from"), "to": s(args,"to")}), r.items)
            }
            Err(e) => ToolOutcome::err(format!("diff failed: {e}")),
        },

        "physis.whatif" => {
            // Counterfactual branch evaluation on the same fold the CLI uses.
            // A branch is a refold, so the premise has to be bounded: over the
            // cap this refuses instead of silently truncating what the caller
            // retracts.
            const MAX_SUPPRESS: usize = 32;
            const MAX_HYPOTHESIZE: usize = 16;
            let focus = s(args, "focus");
            if focus.trim().is_empty() {
                return ToolOutcome::err(
                    "focus is required: the canonical subject under examination",
                );
            }
            // Stale base revision guard: if caller passes base_revision, it must
            // match the current world revision exactly. A mismatch is a typed
            // refusal naming both revisions — the caller must re-observe.
            if let Some(base_rev) = args.get("base_revision").and_then(Value::as_str) {
                let current = rt.snap.revision.as_deref().unwrap_or("<none>");
                if base_rev != current {
                    return ToolOutcome::err_code(
                        crate::schema::ErrorCode::InvalidArgument,
                        format!("base_revision mismatch: caller provided '{base_rev}', current world is '{current}'"),
                        Some("re-observe the workspace to get the current revision"),
                    );
                }
            }
            let suppress: Vec<u64> = args
                .get("suppress")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            if suppress.len() > MAX_SUPPRESS {
                return ToolOutcome::err(format!(
                    "suppress carries {} seqs; the bounded surface accepts {MAX_SUPPRESS} per \
                     evaluation — split the question rather than truncating the premise",
                    suppress.len()
                ));
            }
            let hypothesize: Vec<Value> = args
                .get("hypothesize")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if hypothesize.len() > MAX_HYPOTHESIZE {
                return ToolOutcome::err(format!(
                    "hypothesize carries {} rows; the bounded surface accepts {MAX_HYPOTHESIZE} \
                     per evaluation",
                    hypothesize.len()
                ));
            }
            // Support-driven suppression: the caller names a conclusion, the
            // engine finds the observations that justify it. Retracting a
            // bookkeeping row changes nothing; retracting what an edge cites
            // changes that edge. Without this, "what if this module
            // disappears" is asked against rows that support no edge.
            const MAX_EDGES: usize = 16;
            let mut suppress = suppress;
            let mut support: Vec<Value> = Vec::new();
            let named = args
                .get("suppress_edges")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if named.len() > MAX_EDGES {
                return ToolOutcome::err(format!(
                    "suppress_edges carries {} edges; the bounded surface accepts {MAX_EDGES}",
                    named.len()
                ));
            }
            for e in &named {
                let (src, pred, tgt) = (s(e, "source"), s(e, "predicate"), s(e, "target"));
                let mut seqs: Vec<u64> = Vec::new();
                let mut found = false;
                for rel in &rt.snap.edges {
                    if rel.source.0 == src
                        && rel.target.0 == tgt
                        && rel.predicate.as_str().eq_ignore_ascii_case(&pred)
                    {
                        found = true;
                        for seq in &rel.provenance {
                            if !seqs.contains(seq) {
                                seqs.push(*seq);
                            }
                        }
                    }
                }
                for seq in &seqs {
                    if !suppress.contains(seq) {
                        suppress.push(*seq);
                    }
                }
                support.push(json!({
                    "edge": {"source": src, "predicate": pred, "target": tgt},
                    "found": found,
                    "seqs": seqs,
                    "note": if !found {
                        "no such edge in the canonical world"
                    } else if seqs.is_empty() {
                        "the edge exists but cites no observation (derived without witnesses): \
                         support-based retraction cannot remove it"
                    } else {
                        "the observations this edge rests on"
                    },
                }));
            }
            if suppress.len() > MAX_SUPPRESS {
                return ToolOutcome::err(format!(
                    "the named edges cite {} observation(s) in total; the bounded premise accepts \
                     {MAX_SUPPRESS} — narrow the question",
                    suppress.len()
                ));
            }

            // Parse through the typed intent: one semantic path with the CLI,
            // and the hypothetical rows keep their `steer:hypothesis` label.
            let intent = match physis_steer::SteeringIntent::parse(
                &json!({
                    "focus": focus,
                    "branch": {"suppress": suppress, "hypothesize": hypothesize},
                })
                .to_string(),
            ) {
                Ok(i) => i,
                Err(e) => return ToolOutcome::err(e),
            };
            let ontology = rt.ontology();
            let report = physis_steer::evaluate(&intent, &rt.snap, Some(&ontology));
            let mut text = format!(
                "WHATIF {} — {} candidate(s), base {}, effective {}{}\n(nothing canonical was written)\n",
                report.focus,
                report.candidates.len(),
                report.base_revision.as_deref().unwrap_or("<none>"),
                report.effective_at.to_rfc3339(),
                if report.candidates_truncated {
                    ", enumeration truncated"
                } else {
                    ""
                }
            );
            for c in &report.candidates {
                text.push_str(&format!(
                    "  {} {} — entities +{}/-{} edges +{}/-{} scenario={} unresolved={}\n",
                    c.rank
                        .map(|r| format!("#{r}"))
                        .unwrap_or_else(|| "-".to_string()),
                    c.name,
                    c.diff.entities_added,
                    c.diff.entities_removed,
                    c.diff.edges_added,
                    c.diff.edges_removed,
                    c.scenario_id,
                    c.unresolved.len()
                ));
            }
            for pin in &report.lost_pins {
                text.push_str(&format!("lost pin: {pin}\n"));
            }
            for ambiguity in &report.seq_ambiguities {
                text.push_str(&format!("ambiguous: {ambiguity}\n"));
            }
            let mut structured = serde_json::to_value(&report).unwrap_or_default();
            if let Some(obj) = structured.as_object_mut() {
                // The per-edge resolution report travels with the answer so a
                // caller can see which named support was found and which was not.
                obj.insert("suppression".to_string(), serde_json::Value::Array(support));
            }
            ToolOutcome::ok(structured, text)
        }

        "physis.tms" => {
            // Truth maintenance over a retracted range. The refold happens in
            // physis-query under the runtime's own ontology: a bare refold
            // would report every owl-derived edge as lost.
            const MAX_RANGE: u64 = 512;
            // `from` is required BY PRESENCE, not by being non-zero: the log
            // starts at seq 0 in some worlds (the veneto ingest writes 0..50),
            // so treating 0 as "missing" would make a world's first
            // observation impossible to retract.
            let Some(from) = args.get("from").and_then(Value::as_u64) else {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "from is required: the first seq to retract".to_string(),
                    Some("pass from (the log may start at seq 0)"),
                );
            };
            let to = args.get("to").and_then(Value::as_u64).unwrap_or(from);
            if to < from {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    format!("invalid range: to ({to}) is before from ({from})"),
                    Some("swap the values or check the range direction"),
                );
            }
            if to - from >= MAX_RANGE {
                return ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    format!(
                        "range {from}..{to} spans {} seqs; exceeds bounded cap of {MAX_RANGE}",
                        u128::from(to - from) + 1
                    ),
                    Some("split the retraction into smaller ranges"),
                );
            }
            let ontology = rt.ontology();
            // Optional: link a casefile's claims to the observations they rest
            // on, as COUNTERFACTUAL premises. The claim edges never enter the
            // world — they are the `before` side only — but without them a
            // retraction of an observation that a claim rests on can only say
            // `affected=0` (the measured gap in RETRACTION-FINDING.md).
            let mut claims = serde_json::Value::Null;
            let mut linked_claims: Vec<physis_kernel::Relation> = Vec::new();
            let pin = args.get("preview_base").and_then(Value::as_str);
            let mut casefile_input = None;
            if let Some(arg) = args
                .get("casefile")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                let root_canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
                let p = std::path::Path::new(arg);
                let joined = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    root.join(p)
                };
                let abs = match std::fs::canonicalize(&joined) {
                    Ok(a) => a,
                    Err(e) => {
                        return ToolOutcome::err_code(
                            ErrorCode::InvalidArgument,
                            format!("cannot resolve casefile {arg}: {e}"),
                            Some("pass a workspace-relative path to an existing JSON casefile"),
                        )
                    }
                };
                if !abs.starts_with(&root_canon) {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        format!("casefile {arg} resolves outside the workspace"),
                        Some("the casefile must live inside the workspace root"),
                    );
                }
                let doc = match std::fs::read_to_string(&abs) {
                    Ok(d) => d,
                    Err(e) => {
                        return ToolOutcome::err_code(
                            ErrorCode::InvalidArgument,
                            format!("cannot read casefile {arg}: {e}"),
                            Some("pass a readable JSON casefile"),
                        )
                    }
                };
                match physis_query::claims::claims_as_edges(&doc, &rt.snap) {
                    Ok(report) => {
                        claims = json!({
                            "casefile": arg,
                            "claims_seen": report.claims_seen,
                            "claims_linked": report.claims_linked,
                            "skipped": report
                                .skipped
                                .iter()
                                .map(|(id, why)| json!({"id": id, "why": why}))
                                .collect::<Vec<_>>(),
                        });
                        linked_claims = report.edges;
                    }
                    Err(why) => {
                        return ToolOutcome::err_code(
                            ErrorCode::InvalidArgument,
                            format!("casefile {arg} cannot be linked: {why}"),
                            Some(
                                "a casefile needs a `claims` array with id/claim/geography/period",
                            ),
                        )
                    }
                }
                if pin.is_some() {
                    casefile_input = Some((arg, doc));
                }
            }
            let preview_base = if let Some(pin) = pin {
                let base = match physis_runtime::retraction::tms_preview_base(
                    rt,
                    &ontology,
                    casefile_input
                        .as_ref()
                        .map(|(path, doc)| (*path, doc.as_str())),
                ) {
                    Ok(base) => base,
                    Err(e) => {
                        return ToolOutcome::err_code(
                            ErrorCode::Refused,
                            format!("cannot pin preview evidence: {e}"),
                            Some("discard the preview and reload the world before trying again"),
                        )
                    }
                };
                if pin != "capture" && pin != base {
                    return ToolOutcome::err_code(
                        ErrorCode::Refused,
                        "preview evidence changed",
                        Some("discard the preview and run Why? again to capture a new base"),
                    );
                }
                Some(base)
            } else {
                None
            };
            let report = if linked_claims.is_empty() {
                physis_query::tms::retraction_analysis(&rt.snap, from, to, Some(&ontology))
            } else {
                physis_query::tms::retraction_analysis_with_claims(
                    &rt.snap,
                    &linked_claims,
                    from,
                    to,
                    Some(&ontology),
                )
            };
            let mut text = if let Some(cover) = report.already_retracted {
                // Two different emptinesses must not share one answer: an
                // already-written range is decided, and a caller who reads
                // `affected=0` as "nothing to lose" would be authorizing a
                // write the log already holds.
                format!(
                    "TMS retract {from}..={to} — ALREADY RETRACTED by record seq {} \
                     ({}..={}): the decision is in the log, so this window's rows are out of \
                     the fold and no further edge loses support; revoke that record to \
                     restore them (counterfactual — nothing written)\n",
                    cover.record, cover.from, cover.to
                )
            } else {
                format!(
                    "TMS retract {from}..={to} — {} derived edge(s) affected: {} lost, {} \
                     weakened, {} now asserted directly, {} unchanged; {} asserted edge(s) \
                     leave with the range{} (counterfactual — nothing written)\n",
                    report.affected,
                    report.lost.len(),
                    report.weakened.len(),
                    report.survived_as_asserted.len(),
                    report.unchanged,
                    report.retracted_asserted_edges,
                    if report.truncated > 0 {
                        format!("; {} row(s) truncated", report.truncated)
                    } else {
                        String::new()
                    }
                )
            };
            for l in &report.lost {
                text.push_str(&format!(
                    "  LOST {} -[{}]-> {} justified by {:?}\n",
                    l.source, l.predicate, l.target, l.justification
                ));
            }
            for w in &report.weakened {
                text.push_str(&format!(
                    "  WEAK {} -[{}]-> {} {:?} -> {:?} (confidence {} -> {})\n",
                    w.source,
                    w.predicate,
                    w.target,
                    w.justification_before,
                    w.justification_after,
                    w.confidence_before,
                    w.confidence_after
                ));
            }
            for sa in &report.survived_as_asserted {
                text.push_str(&format!(
                    "  ASSERTED {} -[{}]-> {} (was derived from {:?})\n",
                    sa.source, sa.predicate, sa.target, sa.justification_before
                ));
            }
            if !claims.is_null() {
                // A reader must see which claims entered the counterfactual and
                // which were refused a link, so an `affected=0` answer cannot be
                // mistaken for "the casefile has no conclusions".
                let linked = claims["claims_linked"].as_u64().unwrap_or(0);
                let seen = claims["claims_seen"].as_u64().unwrap_or(0);
                if seen > 0 {
                    text = format!(
                        "{text}claims linked from {}: {linked} of {seen}\n",
                        claims["casefile"].as_str().unwrap_or("?")
                    );
                }
                for claim in &linked_claims {
                    text.push_str(&format!(
                        "  link {} -[{}]-> {} via seq {:?}\n",
                        claim.source.0,
                        claim.predicate.as_str(),
                        claim.target.0,
                        claim.provenance
                    ));
                }
                if let Some(skipped) = claims["skipped"].as_array() {
                    for skip in skipped {
                        text.push_str(&format!(
                            "  SKIP {} — {}\n",
                            skip["id"].as_str().unwrap_or("?"),
                            skip["why"].as_str().unwrap_or("")
                        ));
                    }
                }
            }
            let mut structured = serde_json::to_value(&report).unwrap_or_default();
            if let Some(base) = preview_base {
                structured["preview_base"] = json!(base);
            }
            if let (false, Some(obj)) = (claims.is_null(), structured.as_object_mut()) {
                // Only a call that linked a casefile grows the shape: clients
                // that never pass `casefile` see the same answer as before.
                obj.insert("claims".to_string(), claims);
            }
            ToolOutcome::ok(structured, text)
        }

        "physis.retract" => {
            // The write sibling of `physis.tms`. A tool's access class is
            // static, so "read-only preview + mutating append" cannot share
            // one definition: preview is still available here for an
            // authorized client, but the tool is declared Mutating.
            let operation = args
                .get("operation")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let record = args.get("record").and_then(Value::as_bool).unwrap_or(false);

            let reload = |rt: &mut physis_runtime::Runtime| {
                if let Ok(fresh) = physis_runtime::Runtime::load(&rt.tree) {
                    rt.snap = fresh.snap;
                }
            };

            if operation == "retract" {
                const MAX_RANGE: u64 = 512;
                let Some(from) = args.get("from").and_then(Value::as_u64) else {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        "from is required: the first seq to retract".to_string(),
                        Some("pass from (the log may start at seq 0)"),
                    );
                };
                let to = args.get("to").and_then(Value::as_u64).unwrap_or(from);
                if to < from {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        format!("invalid range: to ({to}) is before from ({from})"),
                        Some("swap the values or check the range direction"),
                    );
                }
                if to - from + 1 > MAX_RANGE {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        format!(
                            "range {from}..{to} spans {} seqs; exceeds bounded cap of {MAX_RANGE}",
                            to - from + 1
                        ),
                        Some("split the retraction into smaller ranges"),
                    );
                }
                let request = physis_runtime::retraction::RetractionRequest {
                    from,
                    to,
                    digest: args
                        .get("digest")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    claims: args
                        .get("claims")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    reason: s(args, "reason"),
                    walk: args.get("walk").and_then(Value::as_str).map(str::to_string),
                    casefile: args
                        .get("casefile")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    authorized_by: s(args, "authorized_by"),
                };
                if !record {
                    return match rt.retraction_preview(&request) {
                        Ok(report) => {
                            let digest = physis_runtime::retraction::report_digest(&report);
                            let text = format!(
                                "RETRACT PREVIEW {from}..={to} — {} affected edge(s), {} lost, \
                                 {} weakened, {} asserted directly; digest {digest}\n\
                                 Nothing written. Authorize with record:true, this digest, \
                                 reason and authorized_by.\n",
                                report.affected,
                                report.lost.len(),
                                report.weakened.len(),
                                report.survived_as_asserted.len()
                            );
                            let mut structured = serde_json::to_value(&report).unwrap_or_default();
                            if let Some(obj) = structured.as_object_mut() {
                                obj.insert("operation".to_string(), json!("retract"));
                                obj.insert("digest".to_string(), json!(digest));
                                obj.insert("written".to_string(), json!(false));
                            }
                            ToolOutcome::ok(structured, text)
                        }
                        Err(why) => ToolOutcome::err(format!("retraction preview failed: {why}")),
                    };
                }
                if request.digest.is_empty() {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        "record:true requires the digest from a preview".to_string(),
                        Some("call again without record to obtain the digest"),
                    );
                }
                if request.reason.trim().is_empty() {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        "record:true requires a reason".to_string(),
                        Some("state why the rows stop being evidence"),
                    );
                }
                if request.authorized_by.trim().is_empty() {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        "record:true requires authorized_by".to_string(),
                        Some("pass an actor:… or human:… identifier"),
                    );
                }
                match rt.retract(&request) {
                    Ok(saved) => {
                        let digest = request.digest.clone();
                        reload(rt);
                        ToolOutcome::ok(
                            json!({
                                "operation": "retract",
                                "written": true,
                                "record": saved.seq,
                                "at": saved.at.to_rfc3339(),
                                "from": request.from,
                                "to": request.to,
                                "digest": digest,
                            }),
                            format!(
                                "RETRACTED {from}..={to} as record seq {} (digest {digest}); \
                                 history keeps the decision",
                                saved.seq
                            ),
                        )
                    }
                    Err(why) => ToolOutcome::err(format!("retraction refused: {why}")),
                }
            } else if operation == "revoke" {
                let Some(revoke) = args.get("revoke").and_then(Value::as_u64) else {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        "operation:revoke requires revoke: the retraction record seq".to_string(),
                        Some("read physis.tms/retractions to find the record seq"),
                    );
                };
                let request = physis_runtime::retraction::RevokeRequest {
                    revoke,
                    reason: s(args, "reason"),
                    authorized_by: s(args, "authorized_by"),
                };
                if !record {
                    let records = rt.retractions().unwrap_or_default();
                    let target = records.iter().find(|r| r.seq == revoke);
                    let revoked = rt
                        .revocations()
                        .unwrap_or_default()
                        .iter()
                        .any(|r| r.request.revoke == revoke);
                    let text = format!(
                        "REVOKE PREVIEW record seq {revoke} — {}, already revoked: {revoked}\n\
                         Nothing written. Authorize with record:true, reason and authorized_by.\n",
                        if target.is_some() {
                            "retraction record found"
                        } else {
                            "NOT FOUND"
                        }
                    );
                    return ToolOutcome::ok(
                        json!({
                            "operation": "revoke",
                            "revoke": revoke,
                            "found": target.is_some(),
                            "already_revoked": revoked,
                            "written": false,
                        }),
                        text,
                    );
                }
                if request.reason.trim().is_empty() {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        "record:true requires a reason".to_string(),
                        Some("state why the decision is withdrawn"),
                    );
                }
                if request.authorized_by.trim().is_empty() {
                    return ToolOutcome::err_code(
                        ErrorCode::InvalidArgument,
                        "record:true requires authorized_by".to_string(),
                        Some("pass an actor:… or human:… identifier"),
                    );
                }
                match rt.revoke(&request) {
                    Ok(saved) => {
                        reload(rt);
                        ToolOutcome::ok(
                            json!({
                                "operation": "revoke",
                                "written": true,
                                "record": saved.seq,
                                "at": saved.at.to_rfc3339(),
                                "revoked": revoke,
                            }),
                            format!(
                                "REVOKED retraction record seq {revoke} as record seq {}; \
                                 the rows return to the fold on the next load",
                                saved.seq
                            ),
                        )
                    }
                    Err(why) => ToolOutcome::err(format!("revoke refused: {why}")),
                }
            } else {
                ToolOutcome::err_code(
                    ErrorCode::InvalidArgument,
                    "operation must be retract or revoke".to_string(),
                    Some("pass operation: retract | revoke"),
                )
            }
        }

        "physis.delta.compare" => {
            let (from, to) = (s(args, "from"), s(args, "to"));
            match rt.diff(&from, &to) {
                Ok(d) => {
                    // Bridge structural delta -> potentially affected tests.
                    let mut related_tests = Vec::new();
                    for a in d.added.iter().chain(d.removed.iter()).take(10) {
                        let name = a.rsplit("::").next().unwrap_or(a);
                        related_tests.extend(rt.engine().related_tests(name).into_iter().take(5));
                    }
                    related_tests.sort();
                    related_tests.dedup();
                    // Reasoning fusion: a changed symbol is not only a caller
                    // set, it may also be what a hypothesis rests on. Exact
                    // source citations only; mentions stay labelled.
                    let mut reasoning = Vec::new();
                    for a in d.added.iter().chain(d.removed.iter()).take(20) {
                        let h = super::reasoning::hypotheses_about(rt, root, a);
                        let unlinked = h["unlinked"]
                            .as_array()
                            .map(|v| !v.is_empty())
                            .unwrap_or(false);
                        let mentions = h["mentions"]
                            .as_array()
                            .map(|v| !v.is_empty())
                            .unwrap_or(false);
                        if h["count"].as_u64().unwrap_or(0) > 0 || unlinked || mentions {
                            reasoning.push(json!({"object": a,
                                "hypotheses": h["hypotheses"], "mentions": h["mentions"],
                                "unlinked": h["unlinked"]}));
                        }
                    }
                    let structured = json!({"from": from, "to": to,
                        "files": d.files, "added": d.added, "removed": d.removed,
                        "affected": d.affected, "stat": d.stat,
                        "reasoning": reasoning,
                        "related_tests": related_tests,
                        "note": "structural delta; semantic (physis-delta) comparison lands with the delta engine port"});
                    let text = format!(
                        "{} -> {}: {} files changed, {} affected",
                        from,
                        to,
                        d.files.len(),
                        d.affected.len()
                    );
                    ToolOutcome::ok(structured, text)
                }
                Err(e) => ToolOutcome::err(format!("diff failed: {e}")),
            }
        }

        "physis.delta.affected" => {
            let target = s(args, "target");
            // An UNKNOWN target is an explicit error: "nothing is
            // observed" and "observed, zero certain callers" are
            // different states and must not share one empty answer.
            // `physis.object.relations` fails closed the same way.
            if rt.engine().resolve(&target) == physis_query::Resolution::Unresolved {
                return ToolOutcome::err_code(
                    ErrorCode::NotFound,
                    format!("target {target} is not observed in this workspace; unknown is not zero"),
                    Some("resolve the canonical id with physis.search, or scan the workspace with physis.observe"),
                );
            }
            // Certain callers only: `used_by` keeps certain-edge
            // semantics, so every row here is a caller that exists.
            let certain: Vec<Value> = rt
                .engine()
                .used_by(&target)
                .into_iter()
                .map(Value::String)
                .collect();
            // MAY_CALL candidates are a separate population, never
            // promoted into the certain list: incoming MAY_CALL edges
            // on the objects the needle resolves to, through the same
            // resolution `used_by` uses.
            let matched: std::collections::BTreeSet<String> = rt
                .engine()
                .search(&target, usize::MAX)
                .into_iter()
                .collect();
            let may_call: Vec<String> = rt
                .snap
                .edges
                .iter()
                .filter(|r| {
                    r.predicate == physis_kernel::RelationType::MayCall
                        && matched.contains(&r.target.0)
                })
                .map(|r| format!("{} --MAY_CALL--> {}", r.source.0, r.target.0))
                .collect();
            // The incident-relations paging mechanism, so a target
            // with more than one page of callers reports the bound and
            // how to continue instead of silently dropping the back of
            // the list. The default of 20 keeps the historical
            // first-page behavior; `limit` lifts the cap explicitly.
            let (offset, limit) = paging_args(args, 20, 2000);
            let (page, meta) = paginate(certain, offset, limit);
            let related_tests = rt.engine().related_tests(&target);
            let invariants = physis_agent::invariants(rt)
                .iter()
                .map(|r| format!("{} {:?}", r.id, r.status))
                .collect::<Vec<_>>();
            let total = meta["total"].as_u64().unwrap_or(0);
            let truncated = meta["truncated"].as_bool().unwrap_or(false);
            // Does the id itself stand for more than one definition? A symbol
            // id is `symbol:{file}::{name}` with no scope, so two `fn new()`
            // in one file merge into one entity and the caller set below is a
            // union. Reported, never silently averaged into "a caller".
            let merged: Vec<String> = matched
                .iter()
                .filter(|id| rt.snap.ambiguous_symbols.contains(*id))
                .cloned()
                .collect();
            let structured = json!({"target": target, "used_by": page,
                "page": meta, "may_call_candidates": may_call,
                "ambiguous_ids": merged,
                "ambiguity_note": if merged.is_empty() { String::new() } else {
                    format!("{} merges more than one definition in its file; the caller set is a union, not one symbol's", merged.join(", "))
                },
                "related_tests": related_tests, "invariants_at_risk": invariants});
            let merged_note = if merged.is_empty() {
                String::new()
            } else {
                " [id merges multiple definitions in its file — caller set is a union]".to_string()
            };
            let text = if truncated {
                format!(
                    "{target}: {} of {} dependent rows (truncated; continue at page.next_offset), {} related test(s), {} MAY_CALL candidate(s){merged_note}",
                    page.len(),
                    total,
                    related_tests.len(),
                    may_call.len()
                )
            } else {
                format!(
                    "{target}: {} dependent rows, {} related test(s), {} MAY_CALL candidate(s){merged_note}",
                    total,
                    related_tests.len(),
                    may_call.len()
                )
            };
            ToolOutcome::ok(structured, text)
        }
        _ => unreachable!("dispatch called without handles()"),
    }
}

/// Whether this module owns `name`.
///
/// Derived from the arms below, so the predicate cannot drift from the
/// set of names actually handled.
pub(crate) fn handles(name: &str) -> bool {
    matches!(
        name,
        "physis.delta.affected"
            | "physis.delta.compare"
            | "physis.diff"
            | "physis.whatif"
            | "physis.retract"
            | "physis.tms"
    )
}
