use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{agent_preview, stage_cfg_edit, Hud};
use crate::textbox;

/// Persist the notebook and report the outcome honestly.
///
/// Every notebook action used to `let _ = hud.nb.save(..)` and then claim
/// success in `nb_status`, so a failed atomic write (read-only store, full
/// disk, a validation failure) left the UI asserting a persistence that never
/// happened. Returns the status to show and sets it.
fn save_notebook(hud: &mut Hud, ok_message: String) -> String {
    match hud.nb.save(&hud.root) {
        Ok(()) => {
            let msg = ok_message.clone();
            hud.nb_status = msg.clone();
            format!("notebook: {msg}")
        }
        Err(e) => {
            let msg = format!("NOT SAVED — {e}");
            hud.nb_status = msg.clone();
            format!("notebook: {msg}")
        }
    }
}

/// N3: move the tab by `delta`, wrapping over the `TABS` array.
/// Tab switches reset the scroll and disarm the two-step
/// notebook delete — the same housekeeping every numeric tab
/// key does.
fn cycle_tab(hud: &mut Hud, delta: isize) {
    let n = crate::app::TABS.len();
    hud.tab = ((hud.tab as isize + delta).rem_euclid(n as isize)) as usize;
    hud.scroll = 0;
    hud.nb_pending_delete = false;
}

/// N16: (re)compile the context lens for the current focus and
/// budget. Shared by the Enter path and `r`. `r` is the explicit
/// re-run, so it calls this even when `compiled_key` did not move:
/// the key records what was compiled, it never refuses a requested
/// recompile.
fn recompile_context(hud: &mut Hud) {
    if hud.tab != 2 || hud.focus.current.is_none() {
        return;
    }
    let key = (
        hud.focus
            .current
            .as_ref()
            .map(|e| e.0.clone())
            .unwrap_or_default(),
        hud.ctx_budget,
    );
    hud.compiled = Some(hud.rt.compile_context_with_patterns(
        &key.0,
        hud.ctx_budget,
        Some(key.0.as_str()),
    ));
    hud.compiled_key = Some(key);
    hud.ctx_recompiles += 1;
}

/// Build a compose input from one notebook cell.
///
/// The label names the cell; the text carries everything readable; a pinned
/// id is passed explicitly so resolution never depends on text parsing alone.
/// Returns `None` for an index that does not exist.
fn compose_input_for(hud: &Hud, i: usize) -> Option<physis_runtime::ComposeInput> {
    let cell = hud.nb.cells.get(i)?;
    let (text, ids) = match cell {
        physis_notebook::Cell::Ref { id, note, .. } => (
            format!("{id} {}", note.as_deref().unwrap_or("")),
            vec![id.clone()],
        ),
        physis_notebook::Cell::Note { id, text } => (
            text.clone(),
            id.as_ref().map(|i| vec![i.clone()]).unwrap_or_default(),
        ),
        physis_notebook::Cell::Step { program, .. } => (program.clone(), vec![]),
        physis_notebook::Cell::Ask { question, .. } => (question.clone(), vec![]),
        physis_notebook::Cell::Goal {
            text,
            target,
            scope,
        } => (
            format!(
                "{text} {} {}",
                scope.as_deref().unwrap_or(""),
                target.as_deref().unwrap_or("")
            ),
            target.iter().cloned().collect(),
        ),
    };
    Some(physis_runtime::ComposeInput::new(
        format!("cell {i}"),
        text,
        ids,
    ))
}

/// Handle a key while the magic box is active.
///
/// Returns true when the key was consumed by the box. Returns false only for
/// the keys that must stay global even mid-typing — `Ctrl-C` (an abort the
/// user must always be able to reach) and `F` (fullscreen, a view toggle
/// rather than text). Everything else, including `q` and `Esc`, belongs to
/// the box.
fn handle_input_key(hud: &mut Hud, k: KeyEvent) -> bool {
    use crossterm::event::KeyModifiers;

    match k.code {
        // Never trap the user in a text field they cannot leave.
        KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return false,
        KeyCode::Char('F') => return false,
        // Ctrl-U clears the line, the readline convention.
        KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
            hud.input_clear();
        }

        KeyCode::Esc => {
            hud.close_input();
            hud.magic_status = Some("textbox closed".into());
        }
        KeyCode::Backspace => hud.input_backspace(),
        KeyCode::Delete => hud.input_delete(),
        KeyCode::Left => hud.input_left(),
        KeyCode::Right => hud.input_right(),
        KeyCode::Home => hud.input_cursor = 0,
        KeyCode::End => hud.input_cursor = hud.search_query.chars().count(),
        KeyCode::Enter => {
            // Leave capture so the command runs through the normal Enter path,
            // which parses and dispatches whatever is in the box.
            hud.close_input();
            hud.magic_status = None;
            return dispatch_command(hud);
        }
        KeyCode::Char(c) => hud.input_insert(c),
        _ => {}
    }
    true
}

/// Run whatever is currently in the magic box.
///
/// Split out of the Enter arm so a command runs the same way whether it was
/// typed into the textbox or seeded programmatically (`--query`, tests). The
/// previous behaviour also meant the command path was only reachable when the
/// box already had text in it from somewhere else.
/// Render a task dossier's outcome, read from the file the CLI wrote.
///
/// Deliberately a plain reader: it deserializes `outcome.json` and formats the
/// verdict it finds. It re-derives nothing, because an outcome recomputed on
/// display would be a second source of truth able to disagree with the record.
fn task_outcome_line(root: &std::path::Path, id: &str) -> String {
    let path = root.join("worktrees").join(id).join("outcome.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return format!(
            "task {id}: no outcome recorded yet ({}); record one with `physis task outcome {id}`",
            path.display()
        );
    };
    match serde_json::from_str::<physis_task::TaskOutcome>(&text) {
        Ok(o) => format!(
            "task {id} · verdict {} · revision {} · {} subject(s) changed · checks: {}",
            format!("{:?}", o.verdict).to_lowercase(),
            o.revision,
            o.changed_subjects.len(),
            if o.checks.is_empty() {
                "none reported".to_string()
            } else {
                o.checks
                    .iter()
                    .map(|c| format!("{}={:?}", c.name, c.status).to_lowercase())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ),
        Err(e) => format!("task {id}: outcome.json unreadable: {e}"),
    }
}

fn dispatch_command(hud: &mut Hud) -> bool {
    // The textbox is reachable from every tab, so a command must run from every
    // tab. The old `hud.tab == 1` gate meant a verb typed anywhere but the
    // Search tab parsed to nothing at all.
    if !hud.search_query.trim().is_empty() {
        let cmd = textbox::parse(&hud.search_query);
        if !matches!(&cmd, textbox::Command::Verb { verb, .. } if verb == "assert") {
            hud.pending_claim = None;
        }
        if !matches!(cmd, textbox::Command::Agent { .. }) {
            hud.pending_agent = None;
        }
        match cmd {
            textbox::Command::Verb { verb, target } => {
                let status = match verb.as_str() {
                        "language" => {
                            match hud.language_report_for(target.as_deref().unwrap_or("")) {
                                Ok(report) => {
                                    hud.language_report = Some((hud.rt.snap.observations.len(), report));
                                    hud.tab = 10;
                                    hud.scroll = 0;
                                    "language inspection · read-only · no independent grounding".into()
                                }
                                Err(error) => format!("language: {error}"),
                            }
                        }
                        "edit" => {
                            // `:edit` opens the focused object's source.
                            match hud.focus.current.as_ref().map(|e| e.0.clone()) {
                                Some(id) if hud.rt.snap.original_id(&id).starts_with("file:") => {
                                    // Editor::open parses `file:<rel>`; under
                                    // opaque renaming hand it the original.
                                    let oid = hud.rt.snap.original_id(&id).to_string();
                                    match physis_editor::Editor::open(&hud.root, &oid) {
                                        Ok(ed) => {
                                            hud.editor = ed;
                                            hud.tab = 17;
                                            hud.scroll = 0;
                                            format!("editor: {}", hud.editor.status)
                                        }
                                        Err(e) => format!("edit: {e}"),
                                    }
                                }
                                Some(id) => format!("edit: {id} is not a file object (editor v1 edits files)"),
                                None => "edit: no focus (search a file first)".into(),
                            }
                        }
                        "help" => {
                            // The UI advertises `:help` in two places
                            // (overview NEXT line, magic hint); refusing it
                            // with "unknown verb" was a broken promise. The
                            // help content lives on tab 12 — open it.
                            hud.tab = 12;
                            hud.scroll = 0;
                            "help · tab 12".into()
                        }
                        "ops" => {
                            // Read-only spatial projection of operation-bearing
                            // world entities. Never mutates the world or focus;
                            // turning it on restores the live exact-id list.
                            let target = target.as_deref().unwrap_or("map").trim();
                            let (name, rest) = match target.split_once(char::is_whitespace) {
                                Some((n, r)) if !r.trim().is_empty() => (n, r.trim()),
                                _ => (target, ""),
                            };
                            if name.eq_ignore_ascii_case("map") {
                                let arg = rest.to_ascii_lowercase();
                                match arg.as_str() {
                                    "on" | "off" | "" => {
                                        let next = match arg.as_str() {
                                            "on" => true,
                                            "off" => false,
                                            _ => !hud.ops_map,
                                        };
                                        hud.ops_map = next;
                                        hud.graph_mode = None;
                                        hud.tab = 8;
                                        hud.scroll = 0;
                                        format!(
                                            "ops: constellation {} · tab 8 · shape only",
                                            if next { "on" } else { "off" }
                                        )
                                    }
                                    other => format!("ops: usage :ops map on|off (got `{other}`)"),
                                }
                            } else if name.eq_ignore_ascii_case("index") {
                                if rest.is_empty() {
                                    hud.graph_mode = Some("ops-index".into());
                                    hud.tab = 8;
                                    hud.scroll = 0;
                                    hud.graph_sel = 0;
                                    "ops index · tab 8 · all exposed verbs".into()
                                } else {
                                    format!("ops: usage :ops index (got `{rest}`)")
                                }
                            } else {
                                format!("ops: usage :ops map on|off | :ops index (got `{name}`)")
                            }
                        }
                        "graph" => {
                            // Read-only projections over the loaded world.
                            // `path` and `jump` take exact canonical ids;
                            // never guess a nearest label. `reset` restores
                            // the navigable incident-edge list.
                            let target = target.as_deref().unwrap_or("neighbors").trim();
                            let (name, rest) = match target.split_once(char::is_whitespace) {
                                Some((n, r)) if !r.trim().is_empty() => (n, r.trim()),
                                _ => (target, ""),
                            };
                            let mode = name.to_ascii_lowercase();
                            if mode == "reset" || mode == "clear" {
                                hud.graph_mode = None;
                                hud.tab = 8;
                                "graph · live edges restored".into()
                            } else if mode == "minimap" {
                                match rest {
                                    "on" | "off" | "" => {
                                        let next = match rest {
                                            "on" => true,
                                            "off" => false,
                                            _ => !hud.graph_minimap,
                                        };
                                        hud.graph_minimap = next;
                                        hud.tab = 8;
                                        format!(
                                            "graph: minimap {} · tab 8 · shape only",
                                            if next { "on" } else { "off" }
                                        )
                                    }
                                    other => format!(
                                        "graph: usage :graph minimap on|off (got `{other}`)"
                                    ),
                                }
                            } else if mode == "path" {
                                let ids: Vec<&str> = rest.split_whitespace().collect();
                                if ids.len() != 2 {
                                    "graph: usage :graph path <from-id> <to-id>".into()
                                } else {
                                    let spec = format!("path|{}|{}", ids[0], ids[1]);
                                    hud.graph_mode = Some(spec);
                                    hud.tab = 8;
                                    hud.scroll = 0;
                                    hud.graph_sel = 0;
                                    format!("graph: path {} → {} · tab 8", ids[0], ids[1])
                                }
                            } else if mode == "jump" {
                                let id = rest.trim();
                                if id.is_empty() {
                                    "graph: usage :graph jump <exact-id>".into()
                                } else if hud.rt.snap.entities.contains_key(id) {
                                    hud.focus.set(physis_kernel::EntityId(id.to_string()));
                                    hud.graph_mode = None;
                                    hud.tab = 8;
                                    format!("graph: focus {id} · tab 8 · exact id")
                                } else {
                                    format!("graph: jump refused — no exact id `{id}`")
                                }
                            } else if crate::app::GRAPH_MODES.contains(&mode.as_str()) {
                                hud.graph_mode = Some(mode.clone());
                                hud.tab = 8;
                                hud.scroll = 0;
                                hud.graph_sel = 0;
                                format!("graph: {mode} · tab 8 · read-only")
                            } else {
                                format!(
                                    "graph: unknown mode `{mode}` · try {}",
                                    crate::app::GRAPH_MODES.join(" ")
                                )
                            }
                        }
                        "categories" => {
                            hud.tab = 10;
                            hud.epistemic_panel = None;
                            "Aristotelian ontology: ten categories · tab 10".into()
                        },
                        "verify" => {
                            let res = target.as_deref()
                                .ok_or_else(|| "usage: :verify A | is_a | B".to_string())
                                .and_then(|s| physis_interface::parse_atom(s, "hud-query").map_err(|e| e.to_string()));
                            match res {
                                Ok(claim) => {
                                    let r = physis_interface::verify(&hud.root, &claim);
                                    let report = format!(
                                        "QUERY: {}\\nVERDICT: {:?}\\nARISTOTELIAN CATEGORY: {}\\nSUPPORT: {:?}\\nREFUTE: {:?}\\nDERIVED PATHS: {:?}\\n\\n{}",
                                        claim.statement(),
                                        r.verdict, r.category, r.positive_evidence, r.negative_evidence,
                                        r.derived_from, r.warning
                                    ).replace("\\n", "\n");
                                    hud.epistemic_panel = Some(report);
                                    hud.tab = 10;
                                    format!("epistemology: {:?} · inspect tab 10",r.verdict)
                                }
                                Err(e) => format!("verify: {e}"),
                            }
                        },
                        "sort" => {
                            match target {
                                None => "usage: :sort <relative-folder> (preview ONLY; physis jarvis --apply sort <folder> for writes)".into(),
                                Some(s) => match physis_interface::sort_plan(&hud.root, &hud.root.join(s.trim())) {
                                    Ok(plan) => {
                                        let mut lines = vec![format!("FILE SORT PREVIEW · {} planned moves · NO FILES MODIFIED",plan.len())];
                                        lines.extend(plan.iter().take(80).map(|m|format!("{} -> {}",m.from.display(),m.to.display())));
                                        if plan.len()>80 { lines.push(format!("... {} more",plan.len()-80)) }
                                        lines.push("To apply explicitly: physis jarvis --apply sort <folder>".into());
                                        hud.epistemic_panel = Some(lines.join("\n"));
                                        hud.tab = 10;
                                        format!("sort: {} proposed moves · inspect tab 10 · preview only",plan.len())
                                    }
                                    Err(e) => format!("sort refused: {e}"),
                                }
                            }
                        },
                        "where" | "causes" | "when" | "relations" => match target {
                            None => format!("usage: :{verb} <object>"),
                            Some(target) => {
                                let rows = physis_interface::related_claims(&hud.root,&target,60);
                                let rows:Vec<_> = rows.into_iter().filter(|(_,c)| match verb.as_str() {
                                    "where" => c.subject == target &&
                                        matches!(c.predicate, physis_interface::Predicate::LocatedAt |
                                            physis_interface::Predicate::Within | physis_interface::Predicate::Position),
                                    "causes" => c.object == target && c.predicate == physis_interface::Predicate::Causes,
                                    "when" => c.subject == target && c.predicate == physis_interface::Predicate::Before,
                                    _ => true,
                                }).collect();
                                let report=if rows.is_empty() { "UNKNOWN: no recorded relevant relationships".into() }
                                    else {rows.iter().take(50).map(|(seq,c)|format!("#{seq} {} @{} (asserted via {})",
                                        c.statement(),c.at.as_deref().unwrap_or("-"),c.source))
                                        .collect::<Vec<_>>().join("\n")};
                                hud.epistemic_panel=Some(format!(
                                    "SYMBOLIC WORLD · {} {}\nEvidence (not certified truth):\n{}",
                                    verb,target,report));
                                hud.tab=10;
                                format!("{}: {} recorded relations · inspect ontology pane",verb,rows.len())
                            }
                        },
                        "world" => {
                            hud.tab = 0;
                            format!("world: {} entities · {} relations · {} observations",
                                hud.rt.snap.entities.len(),hud.rt.snap.edges.len(),hud.rt.snap.observations.len())
                        },
                        "hardware" => {
                            let cpus = std::fs::read_to_string("/sys/devices/system/cpu/online")
                                .unwrap_or_else(|_| "unavailable".into());
                            hud.epistemic_panel = Some(format!(
                                "HARDWARE (READ ONLY)\nCPU online: {}\nPhysis host probe: physis host <path>\nNo privileged device writes without a registered driver and confirmation.",
                                cpus.trim()
                            ));
                            hud.tab = 10;
                            "hardware observed from local sysfs · read only".into()
                        },
                        "ask" => match target {
                            None => "usage: :ask <question> (offline, bounded, evidence only)".into(),
                            Some(question) => {
                                let cc = hud.rt.compile_context(&question, hud.ctx_budget.clamp(100, 1600), None);
                                let a = hud.rt.answer(&question, 8);
                                let s = &cc.stats;
                                hud.epistemic_panel = Some(format!(
                                    "OFFLINE WORLD QUERY: {}\nRESULTS (not certified truth):\n{}\n\nBOUNDED PACKET {} / {} heuristic tokens, {} selected objects\nTRUNCATED {} · BACKEND {} · SEMANTIC {}\n\n{}",
                                    question,
                                    if a.is_empty() { "UNKNOWN: no result".into() } else { a.join("\n") },
                                    s.selected_tokens, s.budget, s.selected_objects,
                                    s.truncated, cc.embedder_label, cc.embedder_semantic, cc.assembled
                                ));
                                hud.tab = 10;
                                format!("ask: {} / {} heuristic tokens, {} results · offline",
                                    s.selected_tokens,s.budget,a.len())
                            }
                        },
                        "assert" => match target {
                            None => "usage: :assert A | is_a | B (requires second identical Enter)".into(),
                            Some(raw) => match physis_interface::parse_atom(&raw, "hud-user") {
                                Err(e) => format!("assert: refused: {e}"),
                                Ok(claim) => {
                                    if hud.pending_claim.as_deref() != Some(raw.as_str()) {
                                        hud.pending_claim = Some(raw.clone());
                                        format!("ASSERTION PREVIEW (not verified): {} · press Enter again to append evidence",
                                            claim.statement())
                                    } else {
                                        hud.pending_claim = None;
                                        match hud.rt.record_claim(&claim) {
                                            Ok(seq) => match physis_runtime::Runtime::load(&hud.root) {
                                                Ok(rt) => {
                                                    hud.rt = rt;
                                                    hud.epistemic_panel = None;
                                                    hud.tab = 10;
                                                    format!("recorded observation #{seq} · assertion only; world refreshed")
                                                }
                                                Err(e) => format!("recorded observation #{seq} but world refresh failed: {e}"),
                                            },
                                            Err(e) => format!("assert write refused: {e}"),
                                        }
                                    }
                                }
                            }
                        },
                        "listen" => {
                            match physis_interface::transcribe_local(None,5) {
                                Ok(transcript) => {
                                    if transcript.trim().eq_ignore_ascii_case(":listen") {
                                        "listen: recursive command refused".into()
                                    } else {
                                        hud.search_query = transcript;
                                        return dispatch_command(hud);
                                    }
                                },
                                Err(e) => format!("offline microphone unavailable: {e}"),
                            }
                        },
                        "zoom" => match target.as_deref() {
                            Some("out") | Some("crate") | None => hud.zoom_out(),
                            Some("in") => hud.zoom_in(),
                            Some("file") => hud.zoom_file(),
                            Some(other) => format!("zoom: unknown direction `{other}` (out|in|crate|file)"),
                        },
                        "module" => {
                            if let Some(target) = target {
                                if let Some(tab) = crate::modules::module_to_tab(&target) {
                                    hud.tab = tab;
                                    hud.scroll = 0;
                                    format!("switched to {target} (tab {tab})")
                                } else {
                                    format!("unknown module: {target}")
                                }
                            } else {
                                "usage: :module <module-id>".into()
                            }
                        }
                        "deps" | "context" => {
                            hud.context_query = target.unwrap_or_default();
                            hud.tab = 2;
                            "deps/context lens".into()
                        }
                        "history" => {
                            hud.tab = 5;
                            "history lens".into()
                        }
                        // `:task <id>` shows the dossier's recorded outcome. Read
                        // only, and it renders whatever the outcome says — a
                        // `failed` or `unrun` verdict is shown as itself, never
                        // softened into a pass.
                        "task" => match target.as_deref() {
                            Some(id) => task_outcome_line(&hud.root, id),
                            // No id: the standing question — is anything failing?
                            // Worst verdict first, and a task with no outcome says
                            // so instead of being left out or shown as a pass.
                            None => {
                                let rows = physis_task::list_tasks(&hud.root);
                                if rows.is_empty() {
                                    format!("task: none under {}", hud.root.join("worktrees").display())
                                } else {
                                    rows.iter()
                                        .map(|s| {
                                            format!(
                                                "{} {} {}",
                                                s.id,
                                                s.verdict
                                                    .map(|v| format!("{v:?}").to_lowercase())
                                                    .unwrap_or_else(|| "no outcome".into()),
                                                s.revision.as_deref().unwrap_or("-"),
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                        .join(" · ")
                                }
                            }
                        },
                        "tests" => {
                            // Honest semantics: related tests for the focused
                            // object, via the query engine. Never a history
                            // dump, never a Tasks tab under a tests label.
                            match hud.focus.current.as_ref().map(|e| e.0.clone()) {
                                None => "tests: no focus (search an object first — \
                                         :tests lists tests related to the focused object)"
                                    .into(),
                                Some(id) => {
                                    let tests = hud.rt.engine().related_tests(&id);
                                    if tests.is_empty() {
                                        format!("tests: none related to {id}")
                                    } else {
                                        let shown: Vec<&str> =
                                            tests.iter().take(6).map(|s| s.as_str()).collect();
                                        let extra = tests.len().saturating_sub(6);
                                        if extra > 0 {
                                            format!(
                                                "tests for {id} ({}): {} (+{extra} more)",
                                                tests.len(),
                                                shown.join(" · ")
                                            )
                                        } else {
                                            format!(
                                                "tests for {id} ({}): {}",
                                                tests.len(),
                                                shown.join(" · ")
                                            )
                                        }
                                    }
                                }
                            }
                        }
                        // No HUD executor for these. Explicit refusal beats a
                        // confirmation path that does nothing on the second
                        // Enter, and beats claiming "executed" after a context
                        // compile.
                        "run" | "write" | "delete" | "execute" => format!(
                            "{verb}: unsupported in HUD (no executor; \
                             use :edit for files)"
                        ),
                        v if textbox::is_mutating(v) => {
                            format!("mutation `{v}` requires confirm (type Enter again to run)")
                        }
                        // Interview verbs: one dispatch surface for the five
                        // palette actions plus the graph traverse verbs.
                        v if textbox::INTERVIEW_VERBS.contains(&v) => {
                            let (status, tab) = hud.interview.dispatch(v, target.as_deref());
                            if tab == 18 {
                                hud.tab = 18;
                            }
                            status
                        }
                        // Cognition verbs: run an editable primitive program,
                        // trace rendered into the status line (full trace:
                        // `--snapshot --view='cognition:<line>'`).
                         "cog" => {
                            let line = target.unwrap_or_default();
                            if line.is_empty() {
                                "usage: :cog <line> (e.g. :cog check svc=up)".into()
                            } else {
                                let prev = hud.cognition.trace.clone();
                                let trace = hud.rt.run_textbox_program(&line, 10);
                                let sel = trace
                                    .selected
                                    .clone()
                                    .unwrap_or_else(|| "(none)".into());
                                let prog: Vec<String> = trace
                                    .program
                                    .steps
                                    .iter()
                                    .map(physis_cognition::render)
                                    .collect();
                                hud.cognition.prev_trace = Some(prev);
                                hud.cognition.line = line.clone();
                                hud.cognition.trace =
                                    physis_runtime::cognition::render_primitive_trace(&trace);
                                hud.tab = 19;
                                format!(
                                    "cog backend={} selected={} prog=[{}]",
                                    trace.backend,
                                    sel,
                                    prog.join(" · ")
                                )
                            }
                        }
                        "nb" => {
                            hud.tab = 15;
                            match target {
                                Some(t) if t.starts_with("add ") => {
                                    let text = &t["add ".len()..];
                                    if hud.nb.add_note(text) {
                                        save_notebook(hud, "note added".into())
                                    } else {
                                        hud.nb_status = "note rejected (empty or full)".into();
                                        "notebook: note rejected".into()
                                    }
                                }
                                Some(t) if t.starts_with("pin ") => {
                                    // `:nb pin <id> [note]` — the optional note
                                    // is what finally makes a pinned cell able
                                    // to carry a note, which is the only thing
                                    // `pin_note` exists to do.
                                    let rest = t["pin ".len()..].trim();
                                    let (id, note) = match rest.split_once(char::is_whitespace) {
                                        Some((i, n)) => (i, n.trim()),
                                        None => (rest, ""),
                                    };
                                    if hud.nb.pin_with_baseline(id, crate::app::ref_fingerprint(hud, id)) {
                                        if !note.is_empty() && !hud.nb.pin_note(id, note) {
                                            hud.nb_status =
                                                format!("pinned {id}, note rejected (too long)");
                                            "notebook: pinned, note too long".into()
                                        } else {
                                            save_notebook(hud, format!("pinned: {id}"))
                                        }
                                    } else {
                                        hud.nb_status = format!("not pinned: {id}");
                                        format!("notebook: already pinned or full ({id})")
                                    }
                                }
                                Some(t) if t.starts_with("note ") => {
                                    // `:nb note <id> [text]` — attach or clear
                                    // the note on an already-pinned cell.
                                    let rest = t["note ".len()..].trim();
                                    let (id, note) = match rest.split_once(char::is_whitespace) {
                                        Some((i, n)) => (i, n.trim()),
                                        None => (rest, ""),
                                    };
                                    if hud.nb.pin_note(id, note) {
                                        save_notebook(
                                            hud,
                                            if note.is_empty() {
                                                format!("note cleared on {id}")
                                            } else {
                                                format!("noted {id}")
                                            },
                                        )
                                    } else {
                                        hud.nb_status =
                                            format!("{id} is not pinned (`:nb pin {id}` first)");
                                        format!("notebook: {id} not pinned")
                                    }
                                }
                                Some(t) if t.starts_with("rm ") => {
                                    let idx: Option<usize> = t["rm ".len()..].parse().ok();
                                    if let Some(i) = idx {
                                        if hud.nb.remove(i).is_some() {
                                            hud.nb_sel = hud.nb_sel.min(hud.nb.cells.len().saturating_sub(1));
                                            save_notebook(hud, "cell removed".into())
                                        } else {
                                            hud.nb_status = format!("no cell at {i}");
                                            format!("notebook: no cell at index {i}")
                                        }
                                    } else {
                                        "notebook: usage: :nb rm <index>".into()
                                    }
                                }
                                Some(t) if t.starts_with("goal ") => {
                                    // `:nb goal <text>` — state or re-state the
                                    // goal. Leaves target and scope alone: moving
                                    // what a goal is about is `:nb point`.
                                    let text = t["goal ".len()..].trim();
                                    if hud.nb.set_goal(text) {
                                        save_notebook(hud, format!("goal: {text}"))
                                    } else {
                                        hud.nb_status =
                                            "goal rejected (empty, too long, or full)".into();
                                        "notebook: goal rejected".into()
                                    }
                                }
                                Some(t) if t.starts_with("point ") => {
                                    // `:nb point <id>` re-points the goal;
                                    // `:nb point -` clears the point. A goal with
                                    // no target reports as a plain note, not as a
                                    // live object that does not exist.
                                    let rest = t["point ".len()..].trim();
                                    let id = if rest == "-" { None } else { Some(rest) };
                                    if hud.nb.goal().is_none() {
                                        hud.nb_status = "no goal yet (`:nb goal <text>`)".into();
                                        "notebook: set a goal before pointing it".into()
                                    } else if hud.nb.point_goal(id) {
                                        save_notebook(
                                            hud,
                                            match id {
                                                Some(i) => format!("goal points at: {i}"),
                                                None => "goal point cleared".into(),
                                            },
                                        )
                                    } else {
                                        hud.nb_status = "goal target rejected (blank)".into();
                                        "notebook: goal target rejected".into()
                                    }
                                }
                                Some(t) if t.starts_with("scope ") => {
                                    // `:nb scope <text>` re-scopes the goal;
                                    // `:nb scope -` clears it.
                                    let rest = t["scope ".len()..].trim();
                                    let s = if rest == "-" { "" } else { rest };
                                    if hud.nb.goal().is_none() {
                                        hud.nb_status = "no goal yet (`:nb goal <text>`)".into();
                                        "notebook: set a goal before scoping it".into()
                                    } else if hud.nb.scope_goal(s) {
                                        save_notebook(
                                            hud,
                                            if s.is_empty() {
                                                "goal scope cleared".into()
                                            } else {
                                                format!("goal scoped: {s}")
                                            },
                                        )
                                    } else {
                                        hud.nb_status = "goal scope rejected (too long)".into();
                                        "notebook: goal scope rejected".into()
                                    }
                                }
                                Some(t) if t.starts_with("open ") => {
                                    // `:nb open <id>` — the named-notebook
                                    // selector (gap 3, planner candidate C1):
                                    // more than `default` becomes reachable,
                                    // and the selection survives a restart.
                                    let id = t["open ".len()..].trim();
                                    match physis_notebook::set_last_selection(&hud.root, id) {
                                        Ok(()) => {
                                            hud.nb = physis_notebook::Notebook::load(&hud.root, id);
                                            hud.nb_sel = 0;
                                            hud.nb_marks.clear();
                                            hud.nb_pending_delete = false;
                                            hud.nb_status =
                                                format!("notebook: {} (open <id> switches)", hud.nb.id);
                                            format!("notebook: opened {id}")
                                        }
                                        Err(e) => {
                                            hud.nb_status = format!("notebook: {e}");
                                            "notebook: refused".into()
                                        }
                                    }
                                }
                                _ => ":nb open <id> | add <text> | pin <id> [note] | note <id> [text] | goal <text> | point <id|-> | scope <text|-> | rm <index>".into(),
                            }
                        }
                        other => format!(
                            "unknown verb `{other}`\n\
                             try: :help :q :arch :quiz :prim :related :cheat :explain\n\
                             world: :deps :tests :history :context :zoom :module :edit :cog :verify :sort :categories\n\
                             notebook: :nb add|pin|note|goal|point|scope|rm · filter: /PRED · agent: /agent <id> <task>"
                        ),
                    };
                hud.magic_status = Some(status);
            }
            textbox::Command::Agent { id, task } => {
                let key = (id.clone(), task.clone());
                if hud.pending_agent.as_ref() == Some(&key) {
                    // Second identical Enter: launch on a
                    // background thread and return immediately
                    // (V16b). The result is applied by
                    // `Hud::run`'s drain when it lands — and
                    // only if the world has not moved since
                    // launch.
                    hud.pending_agent = None;
                    hud.magic_status = Some(hud.spawn_agent(&id, &task));
                } else {
                    hud.magic_status = Some(format!(
                        "{}\n(Enter /agent again to launch)",
                        agent_preview(&hud.rt, &id, &task, hud.ctx_budget)
                    ));
                    hud.push_agent_line(&format!(
                        "preview /agent {id} {task} — card armed (second Enter launches)"
                    ));
                    hud.pending_agent = Some(key);
                }
            }
            textbox::Command::Filter(f) => {
                hud.edge_filter = Some(f);
                hud.magic_status = Some("filter set".into());
            }
            textbox::Command::Shell(c) => {
                hud.magic_status = Some(format!("shell disabled by policy (`{c}` not run)"));
            }
            textbox::Command::Focus(text) => {
                hud.search_query = text.clone();
                hud.magic_status = None;
                hud.search_results = hud.rt.search(&text, 20);
                if let Some(top) = hud.search_results.first() {
                    if let Some(e) = hud.rt.snap.entities.get(&top.entity_id) {
                        hud.focus.set(e.id.clone());
                    }
                }
                let hits: Vec<_> = hud
                    .search_results
                    .iter()
                    .map(|r| physis_search::SearchNodeHit {
                        kind: "node".into(),
                        id: r.entity_id.clone(),
                        label: r.snippet.chars().take(60).collect(),
                        score: r.score as f32,
                        tokens: physis_search::count_tokens(&r.snippet),
                        verdict: None,
                    })
                    .collect();
                let (packed, _used, truncated) = physis_search::pack_token_budgeted(hits, 800);
                if packed.is_empty() {
                    hud.notebook_answer = None;
                    hud.notebook_note = Some("nothing in the graph matches yet".into());
                } else {
                    hud.notebook_answer =
                        Some(physis_search::ask_prompt(&packed, &hud.search_query, false));
                    hud.notebook_note =
                        Some("raw matches — no semantic provider configured".into());
                    let _ = truncated;
                }
            }
            textbox::Command::Empty => {}
        }
    }
    // Post-command tab checks: run on Enter from any tab, so
    // pressing Enter while on tab 2 compiles the context lens
    // and tab 3 computes the diff.
    if hud.tab == 2 && !hud.context_query.trim().is_empty() {
        hud.context_packet = Some(hud.rt.context(&hud.context_query, 800));
    }
    recompile_context(hud);
    if hud.tab == 3 {
        hud.diff_report = hud.rt.diff(&hud.diff_from, &hud.diff_to).ok();
        hud.diff_stat_cache = hud.diff_report.as_ref().map(|d| d.stat.clone());
    }
    true
}

pub fn handle_key(hud: &mut Hud, k: KeyEvent) -> bool {
    // Ctrl-C aborts from anywhere, including the normal view. Raw mode turns
    // off ISIG, so no SIGINT is generated: without this arm the user's standard
    // abort is a keystroke that matches nothing and the TUI looks wedged.
    if k.code == KeyCode::Char('c')
        && k.modifiers
            .contains(crossterm::event::KeyModifiers::CONTROL)
    {
        return false;
    }
    // Ctrl-K is the command palette (grouped/fuzzy/frecency). It opens from
    // anywhere, including an active text box, and is never typed as text.
    if k.code == KeyCode::Char('k')
        && k.modifiers
            .contains(crossterm::event::KeyModifiers::CONTROL)
    {
        hud.cmd_palette = !hud.cmd_palette;
        hud.cmd_palette_query.clear();
        hud.cmd_palette_sel = 0;
        hud.magic_status = Some(if hud.cmd_palette {
            "command palette open".into()
        } else {
            "command palette closed".into()
        });
        return true;
    }
    // Textbox capture comes next: while the box is active it owns printable
    // keys, so `:q` types a `q` instead of quitting. Only a few keys stay
    // global, and they are the ones that must never be trapped in a text field.
    if hud.input_active {
        // Ctrl-C is an abort, not text: honour it as a quit even mid-typing,
        // or the box becomes a place the user cannot escape.
        if k.code == KeyCode::Char('c')
            && k.modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL)
        {
            return false;
        }
        if handle_input_key(hud, k) {
            return true;
        }
    }
    // Ctrl-K command palette owns printable keys while open (typing narrows
    // the ranked list). Unhandled chords still fall through.
    if hud.cmd_palette && crate::command_palette::handle_key(hud, k) {
        return true;
    }
    // N3: module palette (`M`). A modal selection list over the
    // module ids: j/k (and Tab/BackTab) move the cursor, Enter
    // routes exactly like `:module <id>`, Esc closes. Keys the
    // palette does not consume fall through to the normal
    // bindings — the same contract the editor tab follows.
    if hud.module_palette {
        let n = crate::modules::palette_modules().len();
        match k.code {
            KeyCode::Char('j') | KeyCode::Down | KeyCode::Tab => {
                if n > 0 {
                    hud.module_palette_sel = (hud.module_palette_sel + 1).min(n - 1);
                }
                return true;
            }
            KeyCode::Char('k') | KeyCode::Up | KeyCode::BackTab => {
                hud.module_palette_sel = hud.module_palette_sel.saturating_sub(1);
                return true;
            }
            KeyCode::Enter => {
                let mods = crate::modules::palette_modules();
                let sel = hud.module_palette_sel.min(mods.len().saturating_sub(1));
                if let Some(id) = mods.get(sel) {
                    if let Some(tab) = crate::modules::module_to_tab(id) {
                        hud.tab = tab;
                        hud.scroll = 0;
                        hud.nb_pending_delete = false;
                        hud.magic_status = Some(format!("switched to {id} (tab {tab})"));
                    } else {
                        hud.magic_status = Some(format!("unknown module: {id}"));
                    }
                }
                hud.module_palette = false;
                return true;
            }
            KeyCode::Esc => {
                hud.module_palette = false;
                hud.magic_status = Some("module palette closed".into());
                return true;
            }
            _ => {}
        }
    }
    if hud.tab == 14 {
        if let Some(pending) = hud.cfg_edit.take() {
            match k.code {
                KeyCode::Char(c) if c.is_ascii_digit() => {
                    hud.cfg_edit = Some(format!("{pending}{c}"));
                    return true;
                }
                KeyCode::Backspace => {
                    let mut p = pending;
                    p.pop();
                    hud.cfg_edit = Some(p);
                    return true;
                }
                KeyCode::Enter => {
                    hud.cfg_status = stage_cfg_edit(&mut hud.cfg_draft, hud.cfg_sel, &pending);
                    return true;
                }
                KeyCode::Esc => {
                    // Report the cancel and actually leave the mode. This set
                    // only the status line, so `cfg_edit` stayed `Some(..)`:
                    // the next keypress re-entered the editor buffer, so Esc
                    // could never leave the settings tab's edit mode.
                    hud.cfg_edit = None;
                    hud.cfg_status = "edit cancelled".into();
                    return true;
                }
                _ => {
                    hud.cfg_edit = Some(pending);
                    return true;
                }
            }
        }
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => {
                hud.cfg_sel = hud.cfg_sel.saturating_sub(1);
                return true;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                hud.cfg_sel = (hud.cfg_sel + 1).min(hud.cfg_draft.rows().len() - 1);
                return true;
            }
            KeyCode::Char('e') | KeyCode::Enter => {
                hud.cfg_edit = Some(String::new());
                hud.cfg_status = "type a value, Enter to stage, Esc to cancel".into();
                return true;
            }
            KeyCode::Char('s') => {
                match hud.cfg_draft.save_dirty(&hud.cfg_path, &hud.cfg_baseline) {
                    Ok(written) if written.is_empty() => {
                        hud.cfg_status = "no changes to save".into();
                    }
                    Ok(written) => {
                        hud.cfg_status = format!("saved: {}", written.join(", "));
                        hud.cfg_baseline = hud.cfg_draft.clone();
                        // WO-7: reload the runtime config so backend switches
                        // (e.g. sys1_backend) take effect without restarting.
                        hud.rt.reload_config();
                        hud.cfg_status.push_str(" · runtime reloaded");
                    }
                    Err(e) => hud.cfg_status = format!("save failed: {e}"),
                }
                return true;
            }
            KeyCode::Char('r') => {
                hud.cfg_baseline = physis_config::RuntimeConfig::load(Some(&hud.cfg_path));
                hud.cfg_draft = hud.cfg_baseline.clone();
                // WO-7: reload the runtime config + re-sync the embedder
                // factory hook so backends change without restarting the HUD.
                hud.rt.reload_config();
                hud.cfg_status = "reloaded from disk · runtime reloaded".into();
                return true;
            }
            KeyCode::Char('d') => {
                let rows = hud.cfg_baseline.rows();
                // `cfg_sel` is moved by j/k against the *draft* row count but
                // read here against the *baseline*, and both were indexed
                // unguarded. Look the row up by the safe path and say what
                // happened instead of assuming it worked.
                let Some(row) = rows.get(hud.cfg_sel.min(rows.len().saturating_sub(1))) else {
                    hud.cfg_status = "nothing to revert (no config rows)".into();
                    return true;
                };
                let key = row.0;
                let original = row.2.clone();
                match hud.cfg_draft.set(key, &original) {
                    Ok(()) => hud.cfg_status = format!("reverted {key}"),
                    Err(e) => hud.cfg_status = format!("revert of {key} failed: {e}"),
                }
                return true;
            }
            _ => {}
        }
    }
    if hud.tab == 15 {
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => {
                hud.nb_sel = hud.nb_sel.saturating_sub(1);
                return true;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                // `min` alone clamps to the *current* value, so `j` could never
                // advance the notebook cursor. Increment, then clamp.
                hud.nb_sel = (hud.nb_sel + 1).min(hud.nb.cells.len().saturating_sub(1));
                return true;
            }
            KeyCode::Char('n') => {
                match &hud.focus.current {
                    Some(id) => {
                        let baseline = crate::app::ref_fingerprint(hud, &id.0);
                        let pinned = hud.nb.pin_with_baseline(&id.0, baseline);
                        if pinned {
                            // Report the real outcome, not "(saved)" decided
                            // before the write was attempted.
                            save_notebook(hud, format!("pinned {}", id.0));
                        } else {
                            hud.nb_status =
                                format!("not pinned: duplicate or notebook full ({})", id.0);
                        }
                    }
                    None => hud.nb_status = "no focus to pin (search first, then n)".into(),
                }
                return true;
            }
            // L09: explicit re-baseline. Never automatic — the thought is
            // preserved; only the observed fingerprint updates.
            KeyCode::Char('R') => {
                if let Some(cell) = hud.nb.cells.get(hud.nb_sel) {
                    if let Some(id) = cell.object_id().map(|s| s.to_string()) {
                        let baseline = crate::app::ref_fingerprint(hud, &id);
                        if hud.nb.set_baseline(&id, baseline.clone()) {
                            let state = crate::app::ref_state(hud, baseline.as_deref(), &id);
                            save_notebook(hud, format!("baseline refreshed → {state} ({id})"));
                        } else {
                            hud.nb_status = format!("not pinned: {id}");
                        }
                    } else {
                        hud.nb_status = "note cell has no baseline to refresh".into();
                    }
                } else {
                    hud.nb_status = "nothing to refresh".into();
                }
                return true;
            }
            KeyCode::Char('x') => {
                if hud.nb_pending_delete {
                    let removed = hud.nb_sel;
                    if hud.nb.remove(hud.nb_sel).is_some() {
                        hud.nb_sel = hud.nb_sel.saturating_sub(1);
                        // Keep the composition selection coherent: a deleted
                        // cell cannot stay marked, and every later index shifts.
                        hud.nb_marks.retain(|&m| m != removed);
                        for m in hud.nb_marks.iter_mut() {
                            if *m > removed {
                                *m -= 1;
                            }
                        }
                        hud.compose_report = None;
                        hud.compose_pending = None;
                        save_notebook(hud, "cell deleted".into());
                    }
                    hud.nb_pending_delete = false;
                } else {
                    // Only arm the two-step delete when there is something to
                    // delete, and never for an empty notebook.
                    if hud.nb.cells.is_empty() {
                        hud.nb_status = "nothing to delete".into();
                    } else {
                        hud.nb_pending_delete = true;
                        hud.nb_status = "press x again to delete".into();
                    }
                }
                return true;
            }
            KeyCode::Enter => {
                if let Some(id) = hud.nb.cells.get(hud.nb_sel).and_then(|c| c.object_id()) {
                    if let Some(e) = hud.rt.snap.entities.get(id) {
                        hud.focus.set(e.id.clone());
                        hud.nb_status = format!("focused {id}");
                    } else {
                        hud.nb_status = format!("stale reference: {id}");
                    }
                }
                return true;
            }
            KeyCode::Char('a') => {
                let mut hits = Vec::new();
                for cell in hud.nb.cells.iter() {
                    let Some(id) = cell.object_id() else { continue };
                    let label = hud
                        .rt
                        .snap
                        .entities
                        .get(id)
                        .map(|e| e.label.clone())
                        .unwrap_or_else(|| format!("stale: {id}"));
                    hits.push(physis_search::SearchNodeHit {
                        kind: "ref".into(),
                        id: id.to_string(),
                        label: label.chars().take(60).collect(),
                        score: 1.0,
                        tokens: physis_search::count_tokens(&label),
                        verdict: None,
                    });
                }
                let (packed, used, truncated) = physis_search::pack_token_budgeted(hits, 800);
                hud.nb_status = if packed.is_empty() {
                    "nothing pinned yet (n pins the current focus)".into()
                } else {
                    format!(
                        "ask packed {used} tok over {} refs (truncated: {truncated})",
                        packed.len()
                    )
                };
                return true;
            }
            KeyCode::Char(' ') => {
                if hud.nb.cells.is_empty() {
                    hud.nb_status = "nothing to mark".into();
                    return true;
                }
                if let Some(pos) = hud.nb_marks.iter().position(|&m| m == hud.nb_sel) {
                    hud.nb_marks.remove(pos);
                    hud.nb_status = format!(
                        "cell {} unmarked ({} marked)",
                        hud.nb_sel,
                        hud.nb_marks.len()
                    );
                } else if hud.nb_marks.len() >= 2 {
                    hud.nb_status =
                        "selection full: 2 marked (space on a marked cell unmarks)".into();
                } else {
                    hud.nb_marks.push(hud.nb_sel);
                    hud.nb_status = format!(
                        "cell {} marked ({} of 2) · c composes",
                        hud.nb_sel,
                        hud.nb_marks.len()
                    );
                }
                return true;
            }
            KeyCode::Char('c') => {
                if hud.nb_marks.len() != 2 {
                    hud.nb_status = format!(
                        "compose needs 2 marked cells ({} marked; space marks)",
                        hud.nb_marks.len()
                    );
                    return true;
                }
                // A marked cell may have been deleted or re-indexed since it was
                // marked. Drop the stale selection and say so instead of
                // composing whatever now sits at that index.
                if hud.nb_marks.iter().any(|&m| m >= hud.nb.cells.len()) {
                    hud.nb_marks.clear();
                    hud.compose_report = None;
                    hud.compose_pending = None;
                    hud.nb_status = "selection dropped: a marked cell no longer exists".into();
                    return true;
                }
                let (i, j) = (hud.nb_marks[0], hud.nb_marks[1]);
                let (Some(a), Some(b)) = (compose_input_for(hud, i), compose_input_for(hud, j))
                else {
                    hud.nb_status = "selection dropped: a marked cell no longer exists".into();
                    return true;
                };
                let report = {
                    use physis_runtime::WorldView;
                    hud.rt.compose(&a, &b)
                };
                hud.compose_pending = None;
                hud.nb_status = format!(
                    "compose cell {i} × cell {j}: {} op(s), {} graph ref(s)",
                    report.ops.len(),
                    report.shared_refs.len()
                );
                hud.compose_report = Some(report);
                return true;
            }
            KeyCode::Char('m') | KeyCode::Char('g') => {
                use physis_runtime::WorldWriter;
                let action: &'static str = if k.code == KeyCode::Char('m') {
                    "merge"
                } else {
                    "link"
                };
                let Some(report) = hud.compose_report.clone() else {
                    hud.nb_status = "compose first with c, then m (merge) or g (link)".into();
                    return true;
                };
                let offered = report.ops.iter().any(|o| o.id == action);
                if !offered {
                    hud.nb_status = format!("this pair offers no '{action}' operation");
                    return true;
                }
                if hud.compose_pending != Some(action) {
                    hud.compose_pending = Some(action);
                    hud.nb_status = format!("press {action} key again to confirm {action}");
                    return true;
                }
                hud.compose_pending = None;
                let (i, j) = (
                    hud.nb_marks[0].min(hud.nb.cells.len() - 1),
                    hud.nb_marks[1].min(hud.nb.cells.len() - 1),
                );
                let a_part = compose_input_for(hud, i)
                    .map(|c| c.text)
                    .unwrap_or_default();
                let b_part = compose_input_for(hud, j)
                    .map(|c| c.text)
                    .unwrap_or_default();
                if action == "merge" {
                    let merged = format!("merge — {}\n{}", a_part.trim(), b_part.trim());
                    if !hud.nb.add_note(&merged) {
                        hud.nb_status =
                            "merge refused: note cells are capped or the merged text is too long"
                                .into();
                        return true;
                    }
                    let msg =
                        save_notebook(hud, format!("merged cell {i} + cell {j} into a new note"));
                    match hud
                        .rt
                        .record_notebook_action("merge", &report.a.label, &report.b.label)
                    {
                        Ok(seq) => hud.magic_status = Some(format!("{msg} · observation #{seq}")),
                        Err(e) => {
                            hud.magic_status = Some(format!("{msg} · provenance failed: {e}"))
                        }
                    }
                } else {
                    match hud
                        .rt
                        .record_notebook_action("link", &report.a.label, &report.b.label)
                    {
                        Ok(seq) => {
                            hud.nb_status = format!(
                                "linked {} and {} (observation #{seq})",
                                report.a.label, report.b.label
                            )
                        }
                        Err(e) => hud.nb_status = format!("link failed: {e}"),
                    }
                }
                return true;
            }
            _ => {}
        }
    }
    // Editor tab (S9) owns its keys through the HudModule trait, so global
    // bindings (q, tabs, l, …) keep working for anything it does not consume.
    // Enter needs the workspace root and runtime, so it is handled here.
    if hud.tab == 17 && hud.editor.id.is_some() {
        use physis_hud_module::HudModule;
        if k.code == KeyCode::Enter {
            let (msg, receipt) = hud.editor.stage_or_save(&hud.root, &hud.rt);
            let receipt_msg = msg.clone();
            hud.magic_status = Some(msg.clone());
            hud.editor.status = msg;
            if receipt.is_some() {
                // Same loop closure as /agent: re-observe so the change is in
                // the world, then report. Focus is deliberately untouched.
                match physis_runtime::Runtime::load(&hud.root) {
                    Ok(rt) => {
                        hud.rt = rt;
                        hud.observed_at = std::time::SystemTime::now();
                        // Re-baseline the fingerprint. `write_object` already
                        // re-observed on disk, so the tree is current; leaving
                        // the old fingerprint made the next 2-second tick see a
                        // mismatch and run a second full observe of a tree that
                        // had just been observed — and print a spurious
                        // "world auto-refreshed" right after the write.
                        hud.tree_fingerprint = physis_runtime::Runtime::tree_fingerprint(&hud.root);
                    }
                    Err(e) => {
                        // Keep the receipt's status visible: overwriting it with
                        // the refresh error lost the byte/symbol/revision
                        // report the user had just earned.
                        hud.magic_status =
                            Some(format!("{receipt_msg} (world refresh failed: {e})"));
                    }
                }
            }
            return true;
        }
        // `r` needs the workspace root, so it is handled here, not in the
        // trait: reload picks up external changes and is the escape from a
        // stale-write refusal.
        if k.code == KeyCode::Char('r') && !hud.editor.insert_mode {
            let msg = hud.editor.reload(&hud.root);
            hud.magic_status = Some(msg.clone());
            return true;
        }
        if hud.editor.handle_key(k) {
            hud.magic_status = Some(hud.editor.status.clone());
            return true;
        }
    }
    // Cognition tab (19): `r` reruns the last `:cog <line>` and shows the
    // SELECTED diff old→new (edit-then-rerun loop lives in the textbox).
    if hud.tab == 19 && (k.code == KeyCode::Char('r') || k.code == KeyCode::Char('e')) {
        if k.code == KeyCode::Char('e') {
            if hud.cognition.edit_buffer.is_none() {
                let _ = hud.cognition.begin_edit();
            }
            hud.magic_status =
                Some("cognition edit: type to revise, Enter to rerun, Esc to cancel".into());
            return true;
        }
        let line = hud.cognition.line.clone();
        if !line.is_empty() {
            let prev = hud.cognition.trace.clone();
            let trace = crate::modules::cognition::cognition_trace_snapshot(&hud.rt, &line);
            hud.cognition.prev_trace = Some(prev);
            hud.cognition.trace = trace;
            hud.magic_status = Some(hud.cognition.rerun_diff());
        } else {
            hud.magic_status = Some("no trace yet — type :cog <line> first".into());
        }
        return true;
    }
    // Cognition tab edit-buffer: route typed chars + Enter/Esc to the module.
    if hud.tab == 19 && hud.cognition.edit_buffer.is_some() {
        if let KeyCode::Char(c) = k.code {
            if let Some(edited) = hud.cognition.edit_key(c) {
                if edited == "cancelled" {
                    hud.cognition.edit_buffer = None;
                    hud.magic_status = Some("edit cancelled".into());
                } else {
                    hud.cognition.run(&hud.rt, &edited);
                    hud.magic_status = Some(hud.cognition.rerun_diff());
                }
            }
            return true;
        }
        if k.code == KeyCode::Backspace {
            if let Some(b) = &mut hud.cognition.edit_buffer {
                b.pop();
            }
            return true;
        }
        if k.code == KeyCode::Esc {
            hud.cognition.edit_buffer = None;
            hud.magic_status = Some("edit cancelled".into());
            return true;
        }
    }
    match k.code {
        // Open the magic box. `:` and `/` exist only to open it (the textbox
        // grammar starts with them), and `` ` `` opens an empty box for a bare
        // search. Without these the box was display-only.
        KeyCode::Char(':') => {
            hud.open_input(":");
            return true;
        }
        KeyCode::Char('/') => {
            hud.open_input("/");
            return true;
        }
        KeyCode::Char('`') => {
            hud.open_input("");
            return true;
        }
        // V16b: Esc cancels a running delegate instead of
        // quitting — `q` stays the unconditional quit, and Esc
        // keeps its quit meaning whenever no delegate is
        // running, so the binding collides with nothing.
        // (Tab-local Esc handlers above — textbox, module
        // palette, settings, cognition edit — still own Esc
        // while they are active.)
        KeyCode::Esc if hud.running_agent.is_some() => {
            if let Some(status) = hud.cancel_running_agent() {
                hud.magic_status = Some(status);
            }
            return true;
        }
        KeyCode::Char('q') => return false,
        // Esc is a cancel/back key everywhere else in the interface; it
        // must never quit the app (found on the Air test lab: two sessions
        // ended by a stray Esc). With no input open and no agent running
        // there is nothing to cancel — say so instead of exiting.
        KeyCode::Esc => {
            hud.magic_status = Some("esc: nothing to cancel — q quits".into());
            return true;
        }
        KeyCode::Char('r') if hud.tab == 9 => {
            if let Ok(rt) = physis_runtime::Runtime::load(&hud.root) {
                hud.rt = rt;
                hud.observed_at = std::time::SystemTime::now();
                hud.live_scroll = 0;
            }
        }
        KeyCode::Char('r') if hud.tab == 23 => {
            *hud.control_cache.borrow_mut() = None;
            *hud.aoe_cache.borrow_mut() = None;
            *hud.aos_cache.borrow_mut() = None;
            *hud.lab_cache.borrow_mut() = None;
            hud.magic_status = Some("control: refreshed".into());
        }
        KeyCode::Char(c @ '1'..='9') => {
            let n = (c as u8 - b'1') as usize;
            if n < crate::app::TABS.len() {
                hud.tab = n;
                hud.scroll = 0;
                // Disarm the two-step notebook delete. It used to survive a tab
                // switch, so `x`, a tab change, and `x` again deleted whatever
                // cell the cursor had since landed on.
                hud.nb_pending_delete = false;
            }
        }
        KeyCode::Char('0') => {
            hud.tab = 9; // live observe
            hud.scroll = 0;
            hud.nb_pending_delete = false;
        }
        // N3: Tab/BackTab cycle the tabs forward/backward,
        // wrapping over the TABS array, with the same
        // housekeeping (scroll reset, two-step delete
        // disarm) every numeric tab key does.
        KeyCode::Tab => cycle_tab(hud, 1),
        KeyCode::BackTab => cycle_tab(hud, -1),
        KeyCode::Char('o') => {
            hud.tab = 0;
            hud.scroll = 0;
            hud.nb_pending_delete = false;
            hud.module_palette = false;
        }
        KeyCode::Char('m') => {
            hud.tab = 13; // modules
            hud.scroll = 0;
            hud.nb_pending_delete = false;
        }
        // N3: `M` (uppercase — crossterm delivers it as
        // `Char('M')`, with or without SHIFT) opens the module
        // palette. The palette block above owns j/k/Enter/Esc
        // while it is open.
        KeyCode::Char('M') => {
            hud.module_palette = true;
            hud.module_palette_sel = 0;
        }
        KeyCode::Char('F') => {
            hud.fullscreen = !hud.fullscreen;
            hud.magic_status = Some(format!(
                "fullscreen: {}",
                if hud.fullscreen { "on" } else { "off" }
            ));
        }
        // Agent activity pane: scroll the bounded timeline without
        // touching the generic pane scroll used by other tabs.
        KeyCode::Up if hud.tab == 24 => {
            hud.agent_scroll = hud.agent_scroll.saturating_sub(1);
            return true;
        }
        KeyCode::Down if hud.tab == 24 => {
            hud.agent_scroll = (hud.agent_scroll + 1).min(hud.agent_lines.len().saturating_sub(1));
            return true;
        }
        KeyCode::Up if hud.tab == 25 => {
            hud.animalarium.prev();
            return true;
        }
        KeyCode::Down if hud.tab == 25 => {
            hud.animalarium.next();
            return true;
        }
        KeyCode::Up => hud.scroll = hud.scroll.saturating_sub(1),
        KeyCode::Down => {
            hud.scroll = hud.scroll.saturating_add(1);
            // Checks renders a bounded list; scrolling past its last row used
            // to show the empty-viewport text, which read as agreement
            // (ONT-07). Clamp only where the list is bounded.
            if hud.tab == 21 {
                hud.scroll = hud
                    .scroll
                    .min(hud.rt.snap.contradictions.len().saturating_sub(1));
            }
        }
        // Bare `f` clears focus; Ctrl-f is forward and is bound further down. The
        // modifier check keeps the two apart — both arms match `Char('f')`, and the
        // clear arm comes first, so without this Ctrl-f cleared the focus.
        KeyCode::Char('f') if !k.modifiers.contains(KeyModifiers::CONTROL) => {
            hud.focus.clear();
        }
        KeyCode::Char('+') | KeyCode::Char('=') => {
            if hud.tab == 2 {
                hud.ctx_budget = (hud.ctx_budget * 2).min(1_048_576);
            }
        }
        KeyCode::Char('-') => {
            if hud.tab == 2 {
                hud.ctx_budget = (hud.ctx_budget / 2).max(64);
            }
        }
        // N16: `r` on the Context tab is the explicit
        // re-run — it compiles even when `compiled_key` is
        // unchanged, because the user asked for a fresh
        // packet, not a cached one.
        KeyCode::Char('r') if hud.tab == 2 => {
            let before = hud.ctx_recompiles;
            recompile_context(hud);
            hud.magic_status = Some(if hud.ctx_recompiles > before {
                format!("context recompiled (run {})", hud.ctx_recompiles)
            } else {
                "context: no focus to compile (search first)".into()
            });
        }
        // S10 graph pane: on the Relations tab, j/k walk the focused object's
        // incident edges and Enter focuses the selected neighbour through the
        // one focus system. Other tabs keep j/k unused, so nothing changes
        // there. Enter is handled in the global Enter block below (which
        // checks tab 8 explicitly before its other post-checks).
        KeyCode::Char('j') if hud.tab == 8 => {
            let n = crate::app::graph_rows(hud, 30).len();
            hud.graph_sel = (hud.graph_sel + 1).min(n.saturating_sub(1));
        }
        KeyCode::Char('k') if hud.tab == 8 => {
            hud.graph_sel = hud.graph_sel.saturating_sub(1);
        }
        // Scale view: move over the candidate children `:zoom in` listed and
        // take the selected one. The zoom command refuses to choose for the
        // user, so the user has to be able to.
        KeyCode::Char('j') if hud.tab == 16 => {
            let n = hud.scale_children.len();
            hud.scale_sel = (hud.scale_sel + 1).min(n.saturating_sub(1));
        }
        KeyCode::Char('k') if hud.tab == 16 => {
            hud.scale_sel = hud.scale_sel.saturating_sub(1);
        }
        // Interview tab (18): j/k walk the concept graph of the current
        // primitive, `J` descends. Primitive ids are never written into the
        // world focus — the interview lens owns this cursor.
        KeyCode::Char('j') if hud.tab == 18 => {
            let n = hud.interview.nodes.len();
            if n > 0 {
                hud.interview.sel = (hud.interview.sel + 1).min(n - 1);
            }
        }
        KeyCode::Char('k') if hud.tab == 18 => {
            hud.interview.sel = hud.interview.sel.saturating_sub(1);
        }
        KeyCode::Char('J') if hud.tab == 18 => {
            let sel = hud.interview.sel;
            hud.magic_status = Some(hud.interview.select(sel));
        }
        // Agent tab: j/k scroll the activity timeline; g/G jump to
        // the first/last line. No focus or world state is touched.
        KeyCode::Char('j') if hud.tab == 24 => {
            hud.agent_scroll = (hud.agent_scroll + 1).min(hud.agent_lines.len().saturating_sub(1));
            return true;
        }
        KeyCode::Char('k') if hud.tab == 24 => {
            hud.agent_scroll = hud.agent_scroll.saturating_sub(1);
            return true;
        }
        KeyCode::Char('j') if hud.tab == 25 => {
            hud.animalarium.next();
            return true;
        }
        KeyCode::Char('k') if hud.tab == 25 => {
            hud.animalarium.prev();
            return true;
        }
        KeyCode::Char('g') if hud.tab == 24 => {
            hud.agent_scroll = 0;
            return true;
        }
        KeyCode::Char('G') if hud.tab == 24 => {
            hud.agent_scroll = hud.agent_lines.len().saturating_sub(1);
            return true;
        }
        // The concept-graph pane advertises "j/k + Enter"; only `J` was bound,
        // so the advertised key did nothing. Accept Enter as the descend key
        // too — it is what every other list pane in the HUD already means.
        KeyCode::Enter if hud.tab == 18 && !hud.interview.nodes.is_empty() => {
            let sel = hud.interview.sel;
            let msg = hud.interview.select(sel);
            hud.magic_status = Some(msg);
            return true;
        }
        KeyCode::Char('l') => {
            if hud.focus.current.is_none() {
                // Was a completely silent no-op: the lens did not cycle and
                // nothing was reported, so the key looked broken.
                hud.magic_status = Some("lens: no focus — select an object first".into());
            } else {
                let lens = hud.focus.cycle_lens();
                hud.tab = match lens {
                    crate::focus::Lens::Graph => 8,
                    crate::focus::Lens::Relations => 8,
                    crate::focus::Lens::Deps => 2,
                    crate::focus::Lens::History => 5,
                    crate::focus::Lens::Context => 2,
                    crate::focus::Lens::Scale => 16,
                    crate::focus::Lens::Semantic => 20,
                };
            }
        }
        KeyCode::Char('b') => {
            if hud.focus.back() {
                let cur = hud.focus.current.as_ref().map(|e| e.0.clone());
                hud.magic_status = Some(format!(
                    "back → {} ({} ahead)",
                    cur.unwrap_or_else(|| "none".into()),
                    hud.focus.forward_stack().len()
                ));
            } else {
                hud.magic_status = Some("back: at the start of the trail".into());
            }
        }
        // `f` is free because it means clear-focus, and `F` is fullscreen.
        // Forward is the mirror of `b`; it was unbound, so a `b` had no
        // return.
        KeyCode::Char('f') if KeyModifiers::CONTROL == k.modifiers => {
            if hud.focus.forward() {
                let cur = hud.focus.current.as_ref().map(|e| e.0.clone());
                hud.magic_status = Some(format!(
                    "forward → {}",
                    cur.unwrap_or_else(|| "none".into())
                ));
            } else {
                hud.magic_status =
                    Some("forward: nothing ahead (follow something, or `b` first)".into());
            }
        }
        // Containment navigation: the spatial `up`. Goes through the one
        // focus system, so `b` still returns.
        KeyCode::Char('p') => {
            if crate::focus::focus_parent(&mut hud.focus, &hud.rt.snap) {
                let cur = hud.focus.current.as_ref().map(|e| e.0.clone());
                hud.magic_status = Some(format!("parent → {}", cur.unwrap_or_default()));
            } else {
                hud.magic_status = Some("parent: focus has no container in the world".into());
            }
        }
        KeyCode::Enter => {
            // S10: on the Relations tab, Enter focuses the neighbour under the
            // graph cursor. The cursor restarts at the new center's first edge
            // so stepping through relations is a stable, repeatable walk.
            if hud.tab == 8 {
                let rows = crate::app::graph_rows(hud, 30);
                let sel = hud.graph_sel.min(rows.len().saturating_sub(1));
                if let Some(row) = rows.get(sel) {
                    if let Some(e) = hud.rt.snap.entities.get(&row.other) {
                        let (id, pred, outgoing) = (e.id.0.clone(), row.predicate, row.outgoing);
                        hud.focus.set(e.id.clone());
                        hud.graph_sel = 0;
                        hud.magic_status = Some(format!(
                            "focused {id} ({} {pred})",
                            if outgoing { "out" } else { "in" }
                        ));
                    }
                }
                return true;
            }
            // Scale view: take the child under the cursor. `:zoom in` listed
            // candidates and declined to choose; this is where the user does.
            if hud.tab == 16 && !hud.scale_children.is_empty() {
                let sel = hud
                    .scale_sel
                    .min(hud.scale_children.len().saturating_sub(1));
                match hud.scale_children.get(sel).cloned() {
                    Some(id) => {
                        if let Some(e) = hud.rt.snap.entities.get(&id).cloned() {
                            hud.focus.set(e.id);
                            hud.scale_children.clear();
                            hud.scale_sel = 0;
                            hud.scale_zoom = None;
                            hud.magic_status =
                                Some(format!("zoomed in → focused {id} (child {sel})"));
                        } else {
                            hud.magic_status =
                                Some(format!("zoom in: {id} is no longer in the world"));
                        }
                    }
                    None => hud.magic_status = Some("zoom in: no child selected".into()),
                }
                return true;
            }
            dispatch_command(hud);
        }
        _ => {}
    }
    true
}

#[cfg(test)]
mod nav_tests {
    use super::*;
    use physis_kernel::{EntityId, RelationType};

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }
    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }
    fn hud() -> Hud {
        // The hermetic fixture, not the workspace root: loading the ambient
        // 478 MB store made a single one of these tests take minutes.
        crate::tests::hermetic::test_hud()
    }
    fn id(s: &str) -> EntityId {
        EntityId::new("symbol", s)
    }

    #[test]
    fn relationship_panels_preserve_negative_claims() {
        let mut hud = hud();
        let claim = physis_interface::parse_atom("not camera | located_at | lab", "test").unwrap();
        hud.rt.record_claim(&claim).unwrap();
        hud.rt = physis_runtime::Runtime::load(&hud.root).unwrap();
        assert!(crate::views::ontology_snapshot(&hud).contains("NOT camera LocatedAt lab"));
        for query in [
            ":where camera",
            ":relations camera",
            ":verify not camera | located_at | lab",
        ] {
            hud.open_input(query);
            handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            let report = hud.epistemic_panel.as_deref().expect("relationship panel");
            assert!(
                report.contains("NOT camera LocatedAt lab"),
                "{query}: {report}"
            );
        }
        hud.open_input(":assert not camera | located_at | lab");
        handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(hud
            .magic_status
            .as_deref()
            .unwrap_or("")
            .contains("NOT camera LocatedAt lab"));
    }

    /// The round trip that makes `b` navigation rather than a retreat: press
    /// back, press forward, land where you started.
    #[test]
    fn back_then_ctrl_f_returns_to_the_same_focus() {
        let mut hud = hud();
        let a = id("nav-test-a");
        let b = id("nav-test-b");
        hud.focus.set(a.clone());
        hud.focus.set(b.clone());
        handle_key(&mut hud, key('b'));
        assert_eq!(hud.focus.current, Some(a.clone()), "b went back one");
        handle_key(&mut hud, ctrl('f'));
        assert_eq!(
            hud.focus.current,
            Some(b.clone()),
            "ctrl-f returned to where back came from"
        );
    }

    /// A key that does nothing must say so. `b` at the start of the trail used
    /// to be silent, which read as a broken key.
    #[test]
    fn back_at_the_start_of_the_trail_reports_it() {
        let mut hud = hud();
        hud.focus.set(id("nav-test-only"));
        // Drain whatever the load put on the trail.
        while hud.focus.back() {}
        handle_key(&mut hud, key('b'));
        assert!(
            hud.magic_status
                .as_deref()
                .unwrap_or("")
                .contains("start of the trail"),
            "got {:?}",
            hud.magic_status
        );
    }

    /// Following a new object retires the future, so ctrl-f must report
    /// rather than silently teleport.
    #[test]
    fn ctrl_f_with_nothing_ahead_reports_it() {
        let mut hud = hud();
        hud.focus.set(id("nav-test-only-2"));
        handle_key(&mut hud, ctrl('f'));
        assert!(
            hud.magic_status
                .as_deref()
                .unwrap_or("")
                .contains("nothing ahead"),
            "got {:?}",
            hud.magic_status
        );
    }

    /// `p` moves through the one focus system, so the trail keeps the child
    /// and `b` returns. If `p` bypassed `set()`, back would break.
    #[test]
    fn parent_goes_through_the_trail() {
        let mut hud = hud();
        // Find a symbol the world actually contains, so `p` has somewhere to
        // go. A symbol defined in a file is the common case.
        let Some(child) = hud
            .rt
            .snap
            .edges
            .iter()
            .find(|e| e.predicate == RelationType::Defines)
            .map(|e| e.target.clone())
        else {
            // A world with no definitions is a degenerate fixture; the state
            // machine is still tested above.
            return;
        };
        hud.focus.set(child.clone());
        handle_key(&mut hud, key('p'));
        let after = hud.focus.current.clone().expect("parent exists");
        assert_ne!(after, child, "p moved to the container");
        handle_key(&mut hud, key('b'));
        assert_eq!(hud.focus.current, Some(child), "b returns to the child");
    }

    /// An object the world does not contain has no parent, and `p` must say
    /// so instead of clearing focus.
    #[test]
    fn parent_of_an_orphan_reports_and_keeps_focus() {
        let mut hud = hud();
        let orphan = id("nav-test-orphan");
        hud.focus.set(orphan.clone());
        handle_key(&mut hud, key('p'));
        assert_eq!(
            hud.focus.current,
            Some(orphan),
            "focus stays put — no fabricated parent"
        );
        assert!(
            hud.magic_status
                .as_deref()
                .unwrap_or("")
                .contains("no container"),
            "got {:?}",
            hud.magic_status
        );
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn hud() -> Hud {
        // The hermetic fixture, not the workspace root: loading the ambient
        // 478 MB store made a single one of these tests take minutes.
        crate::tests::hermetic::test_hud()
    }

    /// `d` reported "reverted <key>" unconditionally, discarding the `set()`
    /// result, and indexed `rows[hud.cfg_sel]` unguarded.
    #[test]
    fn revert_restores_the_baseline_value() {
        let mut hud = hud();
        hud.tab = 14;
        let key = hud.cfg_baseline.rows()[0].0.to_string();
        let original = hud.cfg_baseline.rows()[0].2.clone();
        hud.cfg_draft
            .set(&key, "12345")
            .expect("set accepts a number");

        crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        );
        assert_eq!(
            hud.cfg_draft.rows()[0].2,
            original,
            "revert must restore the baseline value"
        );
        assert!(
            hud.cfg_status.contains("reverted"),
            "got {:?}",
            hud.cfg_status
        );
    }

    /// `cfg_sel` is a plain field any code can set; an out-of-range value must
    /// report rather than index past the end.
    #[test]
    fn revert_with_an_out_of_range_cursor_does_not_panic() {
        let mut hud = hud();
        hud.tab = 14;
        hud.cfg_sel = 9999;
        let kept = crate::event::handle_key(
            &mut hud,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        );
        assert!(kept, "handled without panicking");
    }

    #[test]
    fn j_and_k_clamp_the_settings_cursor() {
        let mut hud = hud();
        hud.tab = 14;
        hud.cfg_sel = 0;
        let n = hud.cfg_draft.rows().len();
        for _ in 0..(n + 5) {
            crate::event::handle_key(
                &mut hud,
                KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            );
        }
        assert_eq!(hud.cfg_sel, n - 1, "clamped at the last row");
        for _ in 0..(n + 5) {
            crate::event::handle_key(
                &mut hud,
                KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE),
            );
        }
        assert_eq!(hud.cfg_sel, 0, "clamped at the first row");
    }
}
