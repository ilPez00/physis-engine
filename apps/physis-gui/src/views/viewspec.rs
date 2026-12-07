//! The WorldLab lens: a typed `ViewSpec` compiled in-process over the GUI's own
//! world, rendered as claim rows with their premise seqs, the declared
//! components/actions, and any refusal **as a refusal**.
//!
//! This is a renderer of `physis_projection::ViewSpec`, never a second
//! classifier. The retraction classification is the TMS report the CLI also
//! reads, `compile_named` validates the spec against the component registry,
//! and every claim line comes from the engine's own `render()` — so the pane
//! cannot print a line the CLI walkthrough would not.
//!
//! Read-only (`gui2.md:180`): validation is not authorization. The lens
//! proposes nothing, executes nothing, and writes nothing; retraction writes
//! stay on the authorized `physis retract` path.

use crate::app::GuiApp;
use eframe::egui;
use physis_projection::{compile_named_with_layout, Refusal, UseRole, ViewSpec};
use physis_query::tms::RetractionAnalysis;
use physis_query::Snapshot;
use serde_json::Value;

/// The outcome of a compile. A refusal is a value, never a partial view: the
/// pane renders `Refused` as its named classes and shows no spec at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LensOutcome {
    Refused(Vec<Refusal>),
    Rendered(ViewSpec),
}

/// Same defaults as `physis viewspec`: the two components a retraction walk
/// needs, and the one action every declared component offers.
pub(crate) const DEFAULT_COMPONENTS: &str = "exclusion_list, retraction_inspector";
pub(crate) const DEFAULT_ACTIONS: &str = "inspect";
pub(crate) const DEFAULT_ROLE: &str = "evidence";

/// Compile a spec from the names the operator typed. Thin on purpose: the
/// validation, the lens counts and the claim rows are all the engine's.
/// An unknown component therefore becomes `Refused`, because the registry —
/// not this pane — decides what can be drawn.
/// Compile with the layout the workbench saved. Validation still reads the
/// spec's own fields; the layout is presentation data, so it cannot make an
/// unknown component drawable.
pub(crate) fn compile_lens_with_layout(
    snap: &Snapshot,
    analysis: &RetractionAnalysis,
    focus: &str,
    role: UseRole,
    components: &[&str],
    actions: &[&str],
    layout: &str,
) -> LensOutcome {
    match compile_named_with_layout(snap, analysis, focus, role, components, actions, layout) {
        Ok(spec) => LensOutcome::Rendered(spec),
        Err(refusals) => LensOutcome::Refused(refusals),
    }
}

/// A ViewSpec the workbench saved as `viewspec:<id>`. The fields are the
/// stored edit; counts and claims are not read from the observation, because
/// the GUI recompiles them against the current world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SavedViewSpec {
    pub seq: u64,
    pub focus: String,
    pub role: String,
    pub layout: String,
    pub components: Vec<String>,
    pub actions: Vec<String>,
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Read the latest saved `viewspec:<id>` from the snapshot. A missing id is a
/// named error; malformed JSON is a named error; no saved observation is a
/// named error. The caller never gets a partial saved spec.
pub(crate) fn saved_viewspec(snap: &Snapshot, id: &str) -> Result<SavedViewSpec, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("saved viewspec id is empty".to_string());
    }
    let subject = format!("viewspec:{id}");
    let Some(obs) = snap
        .observations
        .iter()
        .filter(|o| o.subject == subject)
        .max_by_key(|o| o.seq)
    else {
        return Err(format!("no saved viewspec `{id}` in this world"));
    };
    let parsed: Value = serde_json::from_str(&obs.body)
        .map_err(|e| format!("saved viewspec `{id}` is corrupt: {e}"))?;
    let string = |key: &str, default: &str| {
        parsed
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or(default)
            .to_string()
    };
    Ok(SavedViewSpec {
        seq: obs.seq,
        focus: string("focus", ""),
        role: string("lens", ""),
        layout: string("layout", "investigation"),
        components: string_list(parsed.get("components")),
        actions: string_list(parsed.get("actions")),
    })
}

/// `N` or `N..=M`, the CLI's `--retract` syntax. An empty field means "no
/// retraction", which yields an honest empty report rather than a guess.
pub(crate) fn parse_range(text: &str) -> Result<Option<(u64, u64)>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let (from, to) = match text.split_once("..") {
        Some((from, to)) => (from, to.trim_start_matches('=')),
        None => (text, text),
    };
    let parse = |s: &str| {
        s.trim().parse::<u64>().map_err(|_| {
            format!("retraction range must be `N` or `N..=M` (unsigned integers), got: `{text}`")
        })
    };
    Ok(Some((parse(from)?, parse(to)?)))
}

/// A comma list as the CLI accepts it: empty entries are dropped, so
/// `"inspect, ,verify"` names two actions rather than three.
fn names(text: &str) -> Vec<&str> {
    text.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

/// The engine's rendered lines, split so the pane can style the header, the
/// declared components/actions and the claim lines without re-formatting a
/// claim. The claim text itself stays engine-owned: the byte-identical line
/// the CLI walkthrough prints is the line this pane shows.
struct RenderedParts {
    header: String,
    components: Option<String>,
    actions: Option<String>,
    claims: Vec<String>,
}

fn rendered_parts(spec: &ViewSpec) -> RenderedParts {
    let mut lines = spec.render().into_iter();
    let header = lines.next().unwrap_or_default();
    let components = if spec.components.is_empty() {
        None
    } else {
        lines.next()
    };
    let actions = if spec.actions.is_empty() {
        None
    } else {
        lines.next()
    };
    RenderedParts {
        header,
        components,
        actions,
        claims: lines.collect(),
    }
}

/// A claim line's fate is its leading word; colour follows the classification,
/// never a re-reading of the row.
fn fate_color(line: &str) -> egui::Color32 {
    if line.starts_with("LOST ") {
        crate::theme::DANGER
    } else if line.starts_with("WEAKENED ") {
        crate::theme::WARN
    } else {
        crate::theme::SUCCESS
    }
}

/// Compile the current inputs over the GUI's snapshot. The analysis is the same
/// engine path `physis viewspec` takes: the runtime's ontology (or none when the
/// world has no root), the optional casefile claims, and the optional range.
fn compile_from_inputs(app: &GuiApp) -> Result<LensOutcome, String> {
    let role = UseRole::parse(&app.lens_role).ok_or_else(|| {
        format!(
            "lens must be one of {}, got: `{}`",
            UseRole::ALL
                .iter()
                .map(|r| r.label())
                .collect::<Vec<_>>()
                .join("|"),
            app.lens_role.trim()
        )
    })?;
    let focus = if app.lens_focus.trim().is_empty() {
        app.focus.clone().unwrap_or_default()
    } else {
        app.lens_focus.trim().to_string()
    };
    let range = parse_range(&app.lens_retract)?;
    let snapshot = app.view_snap();
    let ontology = app.rt.as_ref().map(|rt| rt.ontology());
    let casefile = app.lens_casefile.trim();
    let analysis = match range {
        Some((from, to)) if !casefile.is_empty() => {
            let json = std::fs::read_to_string(casefile)
                .map_err(|e| format!("cannot read casefile {casefile}: {e}"))?;
            let linked = physis_query::claims::claims_as_edges(&json, &snapshot)
                .map_err(|e| format!("casefile refused: {e}"))?;
            physis_query::tms::retraction_analysis_with_claims(
                &snapshot,
                &linked.edges,
                from,
                to,
                ontology.as_ref(),
            )
        }
        Some((from, to)) => {
            physis_query::tms::retraction_analysis(&snapshot, from, to, ontology.as_ref())
        }
        // No range: an honest empty report. The spec still renders its lens
        // counts; a claim row is not invented.
        None => RetractionAnalysis::empty(0, 0),
    };
    let components = names(&app.lens_components);
    let actions = names(&app.lens_actions);
    Ok(compile_lens_with_layout(
        &snapshot,
        &analysis,
        &focus,
        role,
        &components,
        &actions,
        &app.lens_layout,
    ))
}

/// Compile the current inputs and write the outcome into the app state. Both
/// manual compile and saved-spec load use this path, so a saved spec cannot
/// produce a different kind of outcome than a typed one.
fn compile_into_state(app: &mut GuiApp) {
    match compile_from_inputs(app) {
        Ok(outcome) => {
            app.lens_status = match &outcome {
                LensOutcome::Rendered(spec) => format!(
                    "compiled · {} claim row(s) · {} shown / {} excluded / {} incident · layout={}",
                    spec.claims.len(),
                    spec.shown,
                    spec.excluded,
                    spec.incident,
                    spec.layout
                ),
                LensOutcome::Refused(refusals) => {
                    format!("refused · {} refusal(s)", refusals.len())
                }
            };
            app.lens_outcome = Some(outcome);
        }
        Err(error) => {
            app.lens_status = error;
            app.lens_outcome = None;
        }
    }
}

/// Copy a saved ViewSpec into the lens inputs. The caller compiles afterwards;
/// this only restores the edit, never the old counts.
fn apply_saved(app: &mut GuiApp, saved: SavedViewSpec) {
    app.lens_focus = saved.focus;
    app.lens_role = saved.role;
    app.lens_layout = saved.layout;
    app.lens_components = saved.components.join(", ");
    app.lens_actions = saved.actions.join(", ");
}

/// The Lens tab: inputs on top, the compiled spec or the refusal below.
pub fn viewspec(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("WorldLab lens · typed ViewSpec");
    ui.label(crate::theme::muted(
        "One world, one focus, one lens: the engine compiles the spec this pane renders. \
         Read-only — validation is not authorization, so nothing here proposes or executes.",
    ));
    ui.separator();

    // W4: a saved workspace document mounts here. It is the same tab, because
    // the document *is* the arrangement around this lens — a separate tab
    // would be a second place that claims to know the layout.
    if crate::views::workspace::workspace_lens(ui, app) {
        return;
    }
    ui.separator();

    if app.rt.is_none() {
        crate::theme::empty_state(
            ui,
            "no world loaded — open a tree first",
            Some("physis observe ."),
        );
        return;
    }

    let mut compile = false;
    let mut load_saved = false;
    egui::Grid::new("lens-inputs")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("focus");
            ui.add(
                egui::TextEdit::singleline(&mut app.lens_focus)
                    .hint_text(app.focus.clone().unwrap_or_else(|| "claim:C9".into()))
                    .desired_width(460.0),
            );
            ui.end_row();

            ui.label("lens");
            egui::ComboBox::from_id_salt("lens-role")
                .selected_text(app.lens_role.clone())
                .show_ui(ui, |ui| {
                    for role in UseRole::ALL {
                        ui.selectable_value(
                            &mut app.lens_role,
                            role.label().to_string(),
                            role.label(),
                        );
                    }
                });
            ui.end_row();

            ui.label("layout");
            ui.add(
                egui::TextEdit::singleline(&mut app.lens_layout)
                    .hint_text("investigation")
                    .desired_width(260.0),
            );
            ui.end_row();

            ui.label("saved id");
            ui.add(
                egui::TextEdit::singleline(&mut app.lens_saved_id)
                    .hint_text("viewspec:<id> written by the workbench")
                    .desired_width(260.0),
            );
            ui.end_row();

            ui.label("retract");
            ui.add(
                egui::TextEdit::singleline(&mut app.lens_retract)
                    .hint_text("N or N..=M (empty = no retraction)")
                    .desired_width(260.0),
            );
            ui.end_row();

            ui.label("casefile");
            ui.add(
                egui::TextEdit::singleline(&mut app.lens_casefile)
                    .hint_text("optional JSON casefile (read only with a retraction range)")
                    .desired_width(460.0),
            );
            ui.end_row();

            ui.label("components");
            ui.add(egui::TextEdit::singleline(&mut app.lens_components).desired_width(460.0));
            ui.end_row();

            ui.label("actions");
            ui.add(egui::TextEdit::singleline(&mut app.lens_actions).desired_width(460.0));
            ui.end_row();
        });

    ui.horizontal(|ui| {
        if ui
            .button(egui::RichText::new("Compile ViewSpec").strong())
            .clicked()
        {
            compile = true;
        }
        if crate::theme::small_btn(ui, "load saved").clicked() {
            load_saved = true;
        }
        if crate::theme::small_btn(ui, "defaults").clicked() {
            app.lens_role = DEFAULT_ROLE.to_string();
            app.lens_components = DEFAULT_COMPONENTS.to_string();
            app.lens_actions = DEFAULT_ACTIONS.to_string();
            app.lens_layout = "investigation".to_string();
        }
        ui.label(crate::theme::muted(
            "the registry decides what is drawable; an undeclared name refuses the whole spec",
        ));
    });

    if load_saved {
        match saved_viewspec(&app.view_snap(), &app.lens_saved_id) {
            Ok(saved) => {
                let seq = saved.seq;
                apply_saved(app, saved);
                compile_into_state(app);
                app.lens_status = format!("loaded from #{} · {}", seq, app.lens_status);
            }
            Err(error) => {
                app.lens_status = error;
                app.lens_outcome = None;
            }
        }
    }
    if compile {
        compile_into_state(app);
    }
    if !app.lens_status.is_empty() {
        ui.label(crate::theme::muted(&app.lens_status));
    }
    ui.separator();

    let Some(outcome) = app.lens_outcome.clone() else {
        ui.label(crate::theme::muted(
            "not compiled yet — set a focus (empty follows the current selection) and compile",
        ));
        return;
    };
    match outcome {
        LensOutcome::Refused(refusals) => {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(
                    egui::RichText::new(
                        "REFUSED — the registry cannot back this spec; nothing is rendered",
                    )
                    .strong()
                    .color(crate::theme::DANGER),
                );
                for refusal in &refusals {
                    ui.label(
                        egui::RichText::new(refusal.label())
                            .monospace()
                            .color(crate::theme::DANGER),
                    );
                }
            });
            ui.label(crate::theme::muted(
                "A refused spec is a refusal, not a partial view: fix the component, action or \
                 role and compile again.",
            ));
        }
        LensOutcome::Rendered(spec) => {
            let parts = rendered_parts(&spec);
            ui.label(crate::theme::mono(&parts.header));
            if let Some(components) = &parts.components {
                ui.label(crate::theme::muted(components));
            }
            if let Some(actions) = &parts.actions {
                ui.label(crate::theme::muted(actions));
            }
            ui.separator();
            if parts.claims.is_empty() {
                ui.label(crate::theme::muted(
                    "no claim rows — a retraction range a claim cites is what produces one; \
                     this pane invents none",
                ));
                return;
            }
            ui.label(
                egui::RichText::new(format!(
                    "claims under the retraction ({})",
                    parts.claims.len()
                ))
                .strong(),
            );
            for line in &parts.claims {
                // The engine's own line: a LOST claim always carries the
                // premise seqs that held it, in brackets.
                ui.label(
                    egui::RichText::new(line)
                        .monospace()
                        .color(fate_color(line)),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{EntityId, Observation, Relation, RelationType, TemporalValidity};
    use physis_query::tms::retraction_analysis;
    use physis_query::{Entity, Snapshot};

    /// One observation, built through the kernel's own wire shape.
    fn obs(seq: u64, subject: &str, body: &str) -> Observation {
        serde_json::from_value(serde_json::json!({
            "seq": seq,
            "at": "2026-11-19T23:11:00Z",
            "source": "test",
            "subject": subject,
            "body": body,
        }))
        .expect("the kernel's Observation deserializes from its own wire shape")
    }

    /// The Veneto fixture shape the recorded walkthrough used: one external
    /// observation (seq 47) and one derived claim edge citing it — the
    /// `claim:C9 -[DERIVED_FROM]-> ext:eurostat:...` row.
    fn veneto_shaped_world() -> Snapshot {
        let claim = EntityId::new("claim", "C9");
        let trade = EntityId::new("ext", "eurostat:comext:IT:US:HS8481:VALUE_IN_EUROS");
        let mut snap = Snapshot::default();
        for entity in [
            Entity {
                id: claim.clone(),
                kind: "claim".into(),
                label: "Italy exports HS 8481 to the US, 2022".into(),
                evidence: vec![47],
            },
            Entity {
                id: trade.clone(),
                kind: "ext".into(),
                label: "eurostat comext IT/US/8481/2022".into(),
                evidence: vec![47],
            },
        ] {
            snap.entities.insert(entity.id.0.clone(), entity);
        }
        snap.observations = vec![
            obs(
                47,
                "ext:eurostat:comext:IT:US:HS8481:VALUE_IN_EUROS",
                "859322210",
            ),
            obs(48, "claim:C9", "linked to the comext row"),
        ];
        snap.edges = vec![Relation {
            source: claim,
            predicate: RelationType::DerivedFrom,
            target: trade,
            confidence: 0.5,
            provenance: vec![47],
            derivation: Some("casefile link".into()),
            temporal: TemporalValidity::permanent(),
        }];
        snap
    }

    /// The line the recorded receipt carries
    /// (`worldlab-trade-retraction-walk-2026-11-19.json`) and the CLI prints.
    const EXPECTED_LINE: &str =
        "LOST claim:C9 -[DERIVED_FROM]-> ext:eurostat:comext:IT:US:HS8481:VALUE_IN_EUROS justified by [47]";

    /// The pane's rendered claim line carries the premise seq. A render that
    /// drops the justification fails here, because the assertion is on the
    /// exact engine line the pane displays, not on a substring.
    #[test]
    fn the_lens_renders_the_lost_claim_with_its_premise_seq() {
        let snap = veneto_shaped_world();
        let analysis = retraction_analysis(&snap, 47, 47, None);
        let outcome = compile_lens_with_layout(
            &snap,
            &analysis,
            "claim:C9",
            UseRole::Evidence,
            &["retraction_inspector"],
            &["inspect", "verify"],
            "investigation",
        );
        let LensOutcome::Rendered(spec) = outcome else {
            panic!("the declared inspector over an evidence lens must compile");
        };
        let parts = rendered_parts(&spec);
        assert!(
            parts.claims.iter().any(|line| line == EXPECTED_LINE),
            "the pane must show the recorded claim line verbatim; got:\n{}",
            parts.claims.join("\n")
        );
        assert_eq!(
            spec.claims[0].justification,
            vec![47],
            "the premise seq travels with the row, not only in the text"
        );
        assert_eq!(parts.claims.len(), spec.claims.len());
    }

    /// A spec naming an unknown component renders the refusal class and no
    /// spec. Can-fail: if `compile_lens` returned a partially rendered spec
    /// (i.e. skipped the registry validation), this assertion fails because the
    /// outcome would be `Rendered` instead of `Refused`.
    #[test]
    fn an_unknown_component_renders_the_refusal_and_no_spec() {
        let snap = veneto_shaped_world();
        let analysis = retraction_analysis(&snap, 47, 47, None);
        let outcome = compile_lens_with_layout(
            &snap,
            &analysis,
            "claim:C9",
            UseRole::Evidence,
            // One declared component and one name no registry row backs: the
            // whole spec is refused, never partially rendered.
            &["retraction_inspector", "holographic_globe"],
            &["inspect"],
            "investigation",
        );
        assert_eq!(
            outcome,
            LensOutcome::Refused(vec![Refusal::UnknownComponent {
                component: "holographic_globe".into()
            }]),
            "an undeclared component must surface as the named refusal"
        );
    }

    /// The pane accepts the CLI's range syntax, including `..=` and a single
    /// seq, and rejects prose instead of silently retracting nothing.
    #[test]
    fn the_retraction_range_parser_accepts_cli_syntax() {
        assert_eq!(parse_range(""), Ok(None));
        assert_eq!(parse_range("47"), Ok(Some((47, 47))));
        assert_eq!(parse_range("47..=49"), Ok(Some((47, 49))));
        assert_eq!(parse_range("47..49"), Ok(Some((47, 49))));
        assert!(parse_range("forty-seven").is_err());
        assert!(parse_range("1..x").is_err());
    }

    /// A saved spec is the latest observation for its subject, and its layout
    /// is part of the edit. Counts/claims are deliberately absent: the GUI
    /// recompiles them from the current world.
    #[test]
    fn saved_viewspec_reads_the_latest_observation_and_its_layout() {
        let mut snap = Snapshot::default();
        snap.observations = vec![
            obs(
                10,
                "viewspec:demo",
                r#"{"focus":"claim:OLD","lens":"structure","layout":"old","components":["dependency_graph"],"actions":["inspect"]}"#,
            ),
            obs(
                12,
                "viewspec:demo",
                r#"{"focus":"claim:C9","lens":"evidence","layout":"evidence-split","components":["retraction_inspector"],"actions":["inspect","verify"]}"#,
            ),
        ];
        let saved = saved_viewspec(&snap, "demo").expect("the latest saved spec must load");
        assert_eq!(saved.seq, 12);
        assert_eq!(saved.focus, "claim:C9");
        assert_eq!(saved.role, "evidence");
        assert_eq!(saved.layout, "evidence-split");
        assert_eq!(saved.components, vec!["retraction_inspector"]);
        assert_eq!(saved.actions, vec!["inspect", "verify"]);
    }

    #[test]
    fn saved_viewspec_names_a_missing_or_corrupt_spec() {
        let snap = Snapshot::default();
        let missing = saved_viewspec(&snap, "nope").expect_err("missing must be an error");
        assert!(missing.contains("no saved viewspec"));
        let empty = saved_viewspec(&snap, "  ").expect_err("empty id must be an error");
        assert!(empty.contains("id is empty"));

        let mut corrupt = Snapshot::default();
        corrupt
            .observations
            .push(obs(1, "viewspec:bad", "not json"));
        let error = saved_viewspec(&corrupt, "bad").expect_err("corrupt must be an error");
        assert!(error.contains("is corrupt"), "{error}");
    }

    /// The loaded layout reaches the compiled spec and the rendered header;
    /// it is not discarded by the layout-less CLI path.
    #[test]
    fn compiling_with_a_saved_layout_preserves_it_in_the_header() {
        let snap = veneto_shaped_world();
        let analysis = retraction_analysis(&snap, 47, 47, None);
        let outcome = compile_lens_with_layout(
            &snap,
            &analysis,
            "claim:C9",
            UseRole::Evidence,
            &["retraction_inspector"],
            &["inspect"],
            "evidence-split",
        );
        let LensOutcome::Rendered(spec) = outcome else {
            panic!("the declared inspector over an evidence lens must compile");
        };
        assert_eq!(spec.layout, "evidence-split");
        assert!(rendered_parts(&spec)
            .header
            .contains("layout=evidence-split"));
    }

    /// Defaults are the CLI's, so the tab and the verb compile the same spec
    /// when the operator changes nothing.
    #[test]
    fn tab_defaults_match_the_cli_viewspec_defaults() {
        assert_eq!(DEFAULT_ROLE, "evidence");
        assert_eq!(
            names(DEFAULT_COMPONENTS),
            vec!["exclusion_list", "retraction_inspector"]
        );
        assert_eq!(names(DEFAULT_ACTIONS), vec!["inspect"]);
    }
}
