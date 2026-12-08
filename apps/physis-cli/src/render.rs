//! Human-readable rendering for CLI output.
//!
//! Split out of `main.rs` so dispatch and presentation can be read (and
//! changed) independently. These are pure functions over already-computed
//! values — they perform no I/O and no world access, so what a command prints
//! is determined entirely by what it computed.
//!
//! Every command offers `--json` for machines and this text for humans; the
//! JSON path goes through [`emit`], which is why the flag lives here.

pub fn emit<T: serde::Serialize>(json: bool, value: &T, text: &str) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(value).unwrap_or_default()
        );
    } else if text.is_empty() {
        println!("(no results)");
    } else {
        println!("{text}");
    }
}

/// Render a ComposeReport: the two sides, graph-resolved shared references,
/// lexical overlap (labelled lexical), unresolved id-shaped tokens, and the
/// discovered operations with their evidence class. Delegates to the report's
/// own renderer so CLI and HUD snapshots cannot diverge.
pub fn render_compose(r: &physis_runtime::ComposeReport) -> String {
    r.render_text()
}

/// Render a CompiledContext: stats block + selected rows with reasons +
/// dropped rows (why excluded). Token figures are measured by the heuristic
/// counter — a retrieval reduction, never a monetary saving.
pub fn render_compiled(cc: &physis_search::CompiledContext) -> String {
    let s = &cc.stats;
    let bar_w = 24usize;
    let filled = (s.utilization * bar_w as f32).round() as usize;
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(bar_w - filled));
    let mut out = String::new();
    out.push_str(&format!(
        "QUERY: {}\nBUDGET: {} tok (hard) · selected {} / {} tok · utilization {:.1}%\n",
        cc.query,
        s.budget,
        s.selected_tokens,
        s.budget,
        s.utilization * 100.0
    ));
    out.push_str(&format!("[{bar}]\n"));
    out.push_str(&format!(
        "CANDIDATES: {} objects / {} tok · selected {} · dropped {} tok ({:.1}% removed)\n",
        s.candidate_objects,
        s.candidate_tokens,
        s.selected_objects,
        s.dropped_tokens,
        s.reduction_pct * 100.0
    ));
    out.push_str(&format!(
        "STRATEGIES: {} · duplicates: {} · truncated: {}\n",
        s.strategies.join(" + "),
        s.duplicate_objects,
        s.truncated
    ));
    out.push_str(&format!(
        "EMBEDDER: {} (semantic: {}) — reduction is a retrieval figure, not a cost saving\n",
        cc.embedder_label, cc.embedder_semantic
    ));
    // S19: the warm-session cache, said plainly: a hit reused the packet and
    // saved these tokens; a miss says which delta invalidated it.
    if s.cache_hit {
        out.push_str(&format!(
            "CACHE: hit · reused the packet · saved {} tok\n",
            s.saved_tokens
        ));
    } else if s.cache_invalidated > 0 {
        out.push_str(&format!(
            "CACHE: miss · invalidated by {}\n",
            s.invalidated_by.as_deref().unwrap_or("(an unnamed delta)")
        ));
    } else {
        out.push_str("CACHE: miss\n");
    }
    out.push('\n');
    out.push_str("SELECTED\n");
    let mut any = false;
    for c in cc.candidates.iter().filter(|c| c.selected) {
        any = true;
        out.push_str(&format!("  [{}] {} — {}\n", c.kind, c.id, reason_text(c)));
    }
    if !any {
        out.push_str("  (none)\n");
    }
    let dropped: Vec<_> = cc
        .candidates
        .iter()
        .filter(|c| !c.selected)
        .take(6)
        .collect();
    if !dropped.is_empty() {
        out.push_str("\nDROPPED (top 6 of omitted)\n");
        for c in dropped {
            out.push_str(&format!("  [{}] {} — {}\n", c.kind, c.id, reason_text(c)));
        }
    }
    out
}

pub fn render_paths(cc: &physis_search::CompiledContext, snap: &physis_query::Snapshot) -> String {
    let s = &cc.stats;
    let mut out = String::new();
    out.push_str(&format!(
        "QUERY: {}\nBUDGET: {} tok (hard) · selected {} / {} tok · strategies: {}\n",
        cc.query,
        s.budget,
        s.selected_tokens,
        s.budget,
        s.strategies.join(" + ")
    ));
    out.push_str("SELECTED (paths only)\n");
    let sel: Vec<_> = cc.candidates.iter().filter(|c| c.selected).collect();
    if sel.is_empty() {
        out.push_str("  (none)\n");
    }
    for c in &sel {
        let path = match c.kind.as_str() {
            "file" => snap
                .opaque_path_of(&c.id)
                .map(str::to_string)
                .or_else(|| Some(c.id.strip_prefix("file:").unwrap_or(&c.id).to_string())),
            "symbol" => {
                if let Some(p) = snap.opaque_path_of(&c.id) {
                    Some(p.to_string())
                } else {
                    // Resolve to the owning repo file; `crate::…` logical ids
                    // have no real path, so they are omitted — this is "paths
                    // only", and omitting them is what the rendering hypothesis
                    // tests (no crate-shaped text to transcribe on file questions).
                    let after = c.id.strip_prefix("symbol:").unwrap_or(&c.id);
                    match after.rsplit_once("::") {
                        Some((head, _)) if head.contains('/') => Some(head.to_string()),
                        _ => None,
                    }
                }
            }
            _ => None,
        };
        if let Some(p) = path {
            out.push_str(&format!("  {p}\n"));
        }
    }
    out
}

pub fn reason_text(c: &physis_search::ContextCandidate) -> String {
    use physis_search::Reason;
    match &c.reason {
        Some(Reason::ExactMatch) => "exact match".into(),
        Some(Reason::Ranked { rank, fused_score }) => {
            format!("rank {rank} (fused {fused_score:.3})")
        }
        Some(Reason::Neighbor { predicate }) => format!("neighbour via {predicate}"),
        Some(Reason::DuplicateOf { of }) => format!("duplicate of {of}"),
        Some(Reason::BudgetExceeded { needed, remaining }) => {
            format!("over budget (needs {needed}, {remaining} left)")
        }
        Some(Reason::Lifted {
            transition,
            support,
        }) => format!("lifted {transition} (support {support})"),
        Some(Reason::RepresentedBy { id }) => format!("represented by {id}"),
        Some(Reason::WindowClosed { window }) => format!("outside window ({window})"),
        Some(Reason::PatternRepresented { support }) => {
            format!("compressed pattern (support {support})")
        }
        Some(Reason::CacheHit {
            deps_ok,
            similarity,
        }) => format!("cache hit (deps ok: {deps_ok}, sim {similarity:.3})"),
        Some(Reason::CacheInvalidated {
            changed,
            similarity,
        }) => format!(
            "cache invalidated (changed: {}, sim {similarity:.3})",
            changed.join(",")
        ),
        None => "?".into(),
    }
}

pub fn render_packet(p: &physis_query::ContextPacket) -> String {
    let mut s = format!("OBJECT\n{}\n\nPURPOSE\n{}\n", p.object, p.purpose);
    // Spelling normalization and absence are stated before the sections, so
    // a reader meets "this packet answers about a different spelling" or
    // "this object is not in the world" before any "none recorded" line —
    // those two notes change what the empty sections are allowed to mean.
    if let Some(orig) = &p.resolved_from {
        s.push_str(&format!(
            "\nRESOLVED FROM\n- '{orig}' spelled the target with a prefix this world does not \
             carry; the sections below answer about {obj}.\n",
            obj = p.object
        ));
    }
    if let Some(note) = &p.not_in_world {
        s.push_str(&format!("\nNOT IN WORLD\n- {note}\n"));
    }
    let sec = |s: &mut String, name: &str, items: &[String]| {
        s.push_str(&format!("\n{name}\n"));
        // "omitted for budget" and "nothing recorded" are different claims
        // about the world; the packet now tells them apart.
        if p.omitted.iter().any(|title| title == name) {
            s.push_str(
                "- not included: budget cut this section, it is not evidence of absence. \
                 Raise --budget to see it.\n",
            );
            return;
        }
        if items.is_empty() {
            s.push_str("- none recorded (absence of evidence, not evidence of absence)\n");
        } else {
            for i in items {
                s.push_str(&format!("- {i}\n"));
            }
        }
    };
    // A document's own text, first, because it is the answer rather than a
    // pointer to an answer. Empty for code, so nothing else changes.
    if !p.document.is_empty() {
        s.push_str("\nDOCUMENT\n");
        for line in &p.document {
            s.push_str(line);
            s.push('\n');
        }
    }
    sec(&mut s, "DEFINED IN", &p.defined_in);
    sec(&mut s, "DEPENDS ON", &p.depends_on);
    sec(&mut s, "USED BY", &p.used_by);
    // Governing contracts render right after the graph sections: for a code
    // file this is the README text that says what the file must do — often
    // the answer, not a pointer to it.
    if !p.governing_docs.is_empty() {
        s.push_str("\nGOVERNING DOCS\n");
        for block in &p.governing_docs {
            s.push_str(block);
            s.push_str("\n\n");
        }
    }
    if !p.import_walk.is_empty() {
        s.push_str("\nIMPORT WALK\n");
        for path in &p.import_walk {
            s.push_str(&format!("- {path}\n"));
        }
    }
    sec(&mut s, "RELATED TESTS", &p.related_tests);
    sec(&mut s, "RECENT CHANGES", &p.recent_changes);
    sec(&mut s, "CHANGED IN", &p.changed_in);
    sec(&mut s, "INVARIANTS", &p.invariants);
    sec(&mut s, "RELEVANT FILES", &p.relevant_files);
    s.push_str(&format!(
        "\nBUDGET {} tokens {} (truncated: {})",
        p.budget, p.tokens, p.truncated
    ));
    s
}

pub fn render_diff(d: &physis_runtime::DiffReport) -> String {
    let mut s = format!("CHANGED {}..{}\n\n", d.from, d.to);
    s.push_str("FILES\n");
    for f in d.files.iter().take(30) {
        s.push_str(&format!("- {f}\n"));
    }
    if !d.added.is_empty() {
        s.push_str("\nADDED SYMBOLS\n");
        for a in d.added.iter().take(30) {
            s.push_str(&format!("+ {a}\n"));
        }
    }
    if !d.removed.is_empty() {
        s.push_str("\nREMOVED SYMBOLS\n");
        for r in d.removed.iter().take(30) {
            s.push_str(&format!("- {r}\n"));
        }
    }
    if !d.affected.is_empty() {
        s.push_str("\nAFFECTED (dependents)\n");
        for a in d.affected.iter().take(20) {
            s.push_str(&format!("* {a}\n"));
        }
    }
    s.push_str("\nRELEVANT TESTS\n");
    if d.tests.is_empty() {
        s.push_str("- none recorded for the changed files (absence of evidence)\n");
    } else {
        for test in d.tests.iter().take(20) {
            s.push_str(&format!("- {test}\n"));
        }
    }
    s.push_str("\nINVARIANTS\nappend-only history: PASS (diff never mutates)\n");
    s
}

pub fn render_arch(a: &physis_runtime::Architecture) -> String {
    format!(
        "PACKAGES\n{}\n\nMODULES {}\nSYMBOLS {}\nTESTS {}\nENTITIES {}\nRELATIONS {}\nOBSERVATIONS {}\nREVISION {}",
        a.packages.join(", "),
        a.modules, a.symbols, a.tests, a.entities, a.relations, a.observations,
        a.revision.as_deref().unwrap_or("uncommitted"),
    )
}

/// Human-readable route plan (plan mode output).
pub fn render_route_plan(plan: &physis_exec::RoutePlan) -> String {
    let mut out = String::new();
    out.push_str(&format!("INTENT\n  {}\n", plan.intent));
    if !plan.requirements.is_empty() {
        out.push_str(&format!("REQUIRES\n  {}\n", plan.requirements.join("\n  ")));
    }
    match plan.executor.as_deref() {
        Some(executor) => {
            out.push_str(&format!("ROUTE\n  {executor}\n"));
            out.push_str(&format!(
                "EXECUTION PROCESS\n  {}\n",
                plan.execution_process
            ));
            if let Some(target) = &plan.target {
                out.push_str(&format!("TARGET\n  {target}\n"));
            }
            if !plan.borrowed.is_empty() {
                out.push_str(&format!("BORROWED\n  {}\n", plan.borrowed.join(", ")));
            }
            if !plan.excess.is_empty() {
                out.push_str(&format!(
                    "EXCESS SURFACE (unused)\n  {}\n",
                    plan.excess.join(", ")
                ));
            }
            if plan.incoming_mode.as_deref() == Some("steal") {
                out.push_str(&format!(
                    "INCOMING\n  filtered steal on ports {} · session {}\n",
                    plan.incoming_ports
                        .iter()
                        .map(u16::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                    plan.session_key.as_deref().unwrap_or("-"),
                ));
            }
        }
        None => {
            out.push_str("ROUTE\n  none\n");
            for r in &plan.rejected {
                out.push_str(&format!(
                    "WHY NOT {}\n  {}\n",
                    r.executor.to_uppercase(),
                    r.reason
                ));
            }
        }
    }
    out.push_str(&format!("WHY\n  {}\n", plan.reason));
    if !plan.command.is_empty() {
        out.push_str(&format!("COMMAND\n  {}\n", plan.command.join(" ")));
    }
    out.push_str(&format!(
        "WILL EXECUTE\n  {}{}\n",
        plan.will_execute,
        if plan.will_execute {
            ""
        } else {
            " (plan mode; pass --run to execute)"
        }
    ));
    out
}

/// Human-readable run report (run mode output).
pub fn render_run_report(
    plan: &physis_exec::RoutePlan,
    report: &physis_exec::RunReport,
    receipt: &physis_kernel::ActionReceipt,
) -> String {
    let mut out = render_route_plan(plan);
    out.push_str(&format!(
        "\nEXECUTED\n  {}\n",
        report.outcome.argv.join(" ")
    ));
    out.push_str(&format!(
        "EXIT\n  {}\n",
        report
            .outcome
            .exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "killed (timeout)".to_string())
    ));
    if !report.outcome.stdout.trim().is_empty() {
        out.push_str(&format!("STDOUT\n{}\n", report.outcome.stdout.trim_end()));
    }
    if !report.outcome.stderr.trim().is_empty() {
        out.push_str(&format!("STDERR\n{}\n", report.outcome.stderr.trim_end()));
    }
    out.push_str(&format!(
        "RECEIPT\n  id={} verdict={} executor={} target={}\n",
        receipt.id(),
        report.outcome.verdict(),
        receipt.executor,
        receipt.target,
    ));
    out
}

/// Render one advance of a cache-stable session prefix: the bytes a provider
/// prompt cache can reuse, plus how much of this prompt repeats the previous
/// turn. No clock or query is in the prefix — the volatile suffix is appended
/// after it, and only the provider's usage fields can report an actual hit.
pub fn render_prefix(adv: &physis_runtime::SessionAdvance) -> String {
    format!(
        "CACHE-STABLE SESSION {}\n  generation: {}\n  prefix-hash: {}\n  prompt {} B = cacheable prefix {} B + volatile suffix {} B\n  repeat of previous turn: {} B ({:.1}% of prompt)\n  packet lines added: {} · first turn: {} · world moved: {} · cap reached: {}",
        adv.session,
        adv.generation,
        adv.prefix_hash,
        adv.prompt_bytes,
        adv.prefix_bytes,
        adv.volatile_bytes,
        adv.shared_bytes_with_previous,
        adv.reuse_ratio * 100.0,
        adv.lines_added,
        adv.first_turn,
        adv.world_changed,
        adv.cap_reached
    )
}

/// Render the cache-ledger report. Byte counts are measured; the token and
/// dollar columns are estimates at a stated bytes-per-token ratio, and the
/// basis line says so — this must never read like provider telemetry.
pub fn render_cache_report(r: &physis_runtime::CacheReport) -> String {
    format!(
        "CACHE PREFIX REPORT ({})\n  sessions: {} · rows: {} · unreadable ledger lines: {}\n  chat:    {} turns · {} B prompt · {} B reused ({:.1}%)\n  handoff: {} turns · {} B prompt · {} B reused ({:.1}%)\n  measured reuse: {} B\n  estimated (4 B/token): {} tok · saved ${:.6} at the miss-minus-hit rate{}\n  basis: {}",
        r.model,
        r.sessions,
        r.rows,
        r.skipped_lines,
        r.chat.turns,
        r.chat.prompt_bytes,
        r.chat.shared_bytes,
        r.chat.reuse_ratio * 100.0,
        r.handoff.turns,
        r.handoff.prompt_bytes,
        r.handoff.shared_bytes,
        r.handoff.reuse_ratio * 100.0,
        r.measured_shared_bytes,
        r.estimated_shared_tokens,
        r.estimated_saved_usd,
        if r.off_peak { " (off-peak)" } else { "" },
        r.basis
    )
}

/// Render DeepSeek cache accounting. `saved` is input-only by construction;
/// the line says so, because output tokens are billed either way.
pub fn render_cache_usage(
    usage: &physis_search::DeepSeekUsage,
    rates: physis_search::DeepSeekRates,
    cost: &physis_search::DeepSeekCost,
    model: &str,
) -> String {
    format!(
        "DEEPSEEK CACHE USAGE ({model})\n  prompt: {} tok · hit {} · miss {} · hit-rate {:.2}%\n  rates/M: hit ${:.4} · miss ${:.3} · output ${:.3}\n  cost: input ${:.6} · output ${:.6} · total ${:.6}\n  saved: ${:.6} (input only — output is billed either way)",
        usage.hit_tokens + usage.miss_tokens,
        usage.hit_tokens,
        usage.miss_tokens,
        usage.hit_rate() * 100.0,
        rates.hit_per_mtok,
        rates.miss_per_mtok,
        rates.output_per_mtok,
        cost.input_usd,
        cost.output_usd,
        cost.total_usd,
        cost.saved_usd
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_search::{CompiledContext, ContextCandidate, ContextStats};

    /// The surface promised "relevant tests" and printed an unfilled
    /// placeholder for months. Both states must now be explicit.
    #[test]
    fn a_diff_never_prints_a_placeholder_for_its_tests() {
        let report = |tests: Vec<String>| physis_runtime::DiffReport {
            from: "a".into(),
            to: "b".into(),
            files: vec!["crates/x/src/lib.rs".into()],
            stat: " 1 file changed".into(),
            added: Vec::new(),
            removed: Vec::new(),
            affected: Vec::new(),
            tests,
        };
        let empty = render_diff(&report(Vec::new()));
        assert!(!empty.contains("<changed-module>"), "{empty}");
        assert!(empty.contains("none recorded"), "{empty}");

        let named = render_diff(&report(vec!["test:crates/x/src/lib.rs::a_case".into()]));
        assert!(
            named.contains("test:crates/x/src/lib.rs::a_case"),
            "{named}"
        );
        assert!(!named.contains("<changed-module>"), "{named}");
    }

    fn candidate(id: &str, kind: &str, selected: bool) -> ContextCandidate {
        ContextCandidate {
            id: id.into(),
            kind: kind.into(),
            label: id.into(),
            body: id.into(),
            tokens: 1,
            score_lexical: None,
            score_structural: None,
            score_semantic: None,
            score_exact: false,
            fused_rank: None,
            fused_score: None,
            selected,
            reason: None,
        }
    }

    #[test]
    fn paths_render_keeps_repo_paths_and_omits_crate_ids() {
        let cc = CompiledContext {
            query: "q".into(),
            embedder_label: "offline",
            embedder_semantic: false,
            focus: None,
            candidates: vec![
                candidate("file:crates/example/src/lib.rs", "file", true),
                candidate("symbol:crates/example/src/lib.rs::target", "symbol", true),
                candidate("symbol:crate::example::target", "symbol", true),
                candidate("file:crates/example/src/elsewhere.rs", "file", false),
            ],
            stats: ContextStats {
                budget: 10,
                candidate_objects: 4,
                candidate_tokens: 4,
                selected_objects: 3,
                selected_tokens: 3,
                dropped_tokens: 1,
                duplicate_objects: 0,
                truncated: false,
                strategies: vec!["exact"],
                utilization: 0.3,
                reduction_pct: 0.25,
                cache_hit: false,
                saved_tokens: 0,
                invalidated_by: None,
                lifted_selected: 0,
                represented_facts: 0,
                represented_tokens: 0,
                compressed_tokens: 0,
                compression_ratio: 0.0,
                exceptions_retained: 0,
                lifted_receipts: Vec::new(),
                pattern_candidates: 0,
                pattern_certified: 0,
                cache_hits: 0,
                cache_invalidated: 0,
                withheld_restricted: 0,
            },
            assembled: String::new(),
            assembled_tokens: 0,
        };

        let text = render_paths(&cc, &physis_query::Snapshot::default());
        assert!(text.contains("crates/example/src/lib.rs"));
        assert!(!text.contains("crate::"));
        assert!(!text.contains("elsewhere.rs"));
    }

    #[test]
    fn route_plan_renders_borrowed_reality_and_route() {
        let request = physis_exec::ExecRequest {
            intent: "verify demo-api against cluster reality".to_string(),
            caps: vec![
                "process.local".into(),
                "network.cluster".into(),
                "dns.cluster".into(),
                "environment.target".into(),
            ],
            target: Some("deploy/demo-api@physis-loop".into()),
            command: vec!["echo".into(), "hi".into()],
            ..Default::default()
        };
        let plan = physis_exec::plan(&request).unwrap();
        let text = render_route_plan(&plan);
        assert!(text.contains("mirrord"), "route shown: {text}");
        assert!(text.contains("network.cluster"), "borrowed shown: {text}");
        assert!(text.contains("WILL EXECUTE"), "plan mode banner: {text}");
        assert!(text.contains("pass --run"), "plan mode hint: {text}");
    }

    #[test]
    fn rejected_route_plan_explains_every_candidate() {
        let request = physis_exec::ExecRequest {
            caps: vec!["gpu".into()],
            ..Default::default()
        };
        let plan = physis_exec::plan(&request).unwrap();
        let text = render_route_plan(&plan);
        assert!(text.contains("ROUTE\n  none"), "no route: {text}");
        for exec in ["LOCAL", "MIRRORD", "SSH"] {
            assert!(text.contains(exec), "rejection for {exec}: {text}");
        }
    }

    #[test]
    fn action_receipt_records_executor_target_and_verdict() {
        let dir = tempfile::tempdir().unwrap();
        let request = physis_exec::ExecRequest {
            intent: "local smoke".to_string(),
            caps: vec!["process.local".into()],
            command: vec!["sh".into(), "-c".into(), "echo receipt-ok".into()],
            ..Default::default()
        };
        let mut plan = physis_exec::plan(&request).unwrap();
        plan.will_execute = true;
        let report =
            physis_exec::run_plan(&plan, std::time::Duration::from_secs(5), dir.path()).unwrap();
        let receipt = physis_exec::record_action_receipt(dir.path(), &plan, &report);
        assert_eq!(receipt.executor, "local");
        assert_eq!(receipt.verdict, physis_kernel::Verdict::Pass);
        assert!(receipt.validate(), "receipt must be self-consistent");
        // Receipt survives its own tamper check.
        let stored = receipt.id();
        assert!(receipt.matches_stored_id(&stored));
        // Ingested through the existing observation log.
        let paths = physis_store::StorePaths::for_tree(dir.path());
        let (obs, _) = physis_store::load_observations(&paths.observations());
        let receipt_obs = obs.iter().find(|o| o.subject.starts_with("receipt:"));
        assert!(receipt_obs.is_some(), "receipt observation must be logged");
        assert!(receipt_obs.unwrap().body.contains("executor=local"));
    }
}
