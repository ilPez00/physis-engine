//! Objects: one kind-agnostic list over the whole snapshot.
//!
//! Deliberately not per-kind: whatever kind the fold produces (including one
//! invented tomorrow) shows up here with no code change. Selection goes
//! through `GuiApp::select`, the one selection owner.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};

use crate::app::{GuiApp, Tab};
use eframe::egui;

/// Edges/observations shown for the selected object before the preview is cut.
const MENTION_LIMIT: usize = 50;

/// Entity ids grouped by their own kind; `entities` is a BTreeMap and the
/// group map is too, so both orderings are deterministic.
fn grouped(snap: &physis_query::Snapshot, needle: &str) -> BTreeMap<String, Vec<String>> {
    let needle = needle.trim().to_lowercase();
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (id, entity) in &snap.entities {
        if !needle.is_empty() && !id.to_lowercase().contains(&needle) {
            continue;
        }
        groups
            .entry(entity.kind.clone())
            .or_default()
            .push(id.clone());
    }
    groups
}

/// Exact evidence/provenance for the selected object.
///
/// Prefer the entity's declared evidence observations (exact seq refs) so
/// provenance is cited, not guessed from substring mentions. Relationship/edge
/// context from the biography may be added, but observation mentions are never
/// guessed when exact evidence exists. Falls back to the full shared biography
/// when no exact evidence is recorded.
fn mentions(snap: &physis_query::Snapshot, id: &str, limit: usize) -> (Vec<String>, bool) {
    if let Some(entity) = snap.entities.get(id) {
        if !entity.evidence.is_empty() {
            let mut wanted = entity.evidence.clone();
            wanted.sort_unstable();
            wanted.dedup();
            let total = wanted.len();
            let mut cut = total > limit;
            wanted.truncate(limit);
            let by_seq: std::collections::BTreeMap<u64, &physis_kernel::Observation> =
                snap.observations.iter().map(|o| (o.seq, o)).collect();
            let mut rows: Vec<String> = Vec::with_capacity(wanted.len());
            for seq in wanted {
                if let Some(o) = by_seq.get(&seq) {
                    rows.push(format!(
                        "#{} {:<9} {}: {}",
                        o.seq, "evidence", o.source.0, o.body
                    ));
                } else {
                    rows.push(format!(
                        "#{} {:<9} missing observation (not in snapshot)",
                        seq, "evidence"
                    ));
                }
            }
            if cut {
                rows.push(format!("… truncated: {} of {} entries", rows.len(), total));
                return (rows, true);
            }
            // add relationship/edge context from biography, but not observation mentions
            let bio = physis_query::biography::biography(snap, id, limit);
            for e in &bio.entries {
                if e.kind == "observation" {
                    continue;
                }
                let row = format!("#{} {:<9} {}", e.seq, e.kind, e.summary);
                if !rows.contains(&row) {
                    rows.push(row);
                }
            }
            if bio.truncated {
                rows.push(format!(
                    "… truncated: {} of {} entries",
                    rows.len(),
                    bio.total.max(total)
                ));
                cut = true;
            }
            return (rows, cut);
        }
    }

    let bio = physis_query::biography::biography(snap, id, limit);
    let mut rows: Vec<String> = bio
        .entries
        .iter()
        .map(|e| format!("#{} {:<9} {}", e.seq, e.kind, e.summary))
        .collect();
    if bio.merged {
        rows.insert(
            0,
            "merged: this id collapsed out of more than one source".into(),
        );
    }
    if bio.truncated {
        rows.push(format!(
            "… truncated: {} of {} entries",
            bio.entries.len(),
            bio.total
        ));
    }
    // The placeholder is an absence statement: only honest when nothing
    // was cut. A truncated biography has content the limit hid — saying
    // "no observation names this id" there would be a lie.
    if rows.is_empty() && !bio.truncated {
        rows.push("no observation names this id and no edge touches it".into());
    }
    (rows, bio.truncated)
}

#[derive(Clone)]
struct Preview {
    snapshot: Weak<physis_query::Snapshot>,
    id: String,
    rows: Vec<String>,
    cut: bool,
}

// Same weak-snapshot memo pattern as graph edge provenance; do not retain old worlds.
fn preview(
    ctx: &egui::Context,
    snap: &Arc<physis_query::Snapshot>,
    id: &str,
) -> (Vec<String>, bool) {
    ctx.data_mut(|data| {
        let key = egui::Id::unique("objects-evidence-preview");
        if let Some(old) = data.get_temp::<Preview>(key) {
            if old.id == id
                && old
                    .snapshot
                    .upgrade()
                    .is_some_and(|s| Arc::ptr_eq(&s, snap))
            {
                return (old.rows, old.cut);
            }
        }
        let (rows, cut) = mentions(snap, id, MENTION_LIMIT);
        data.insert_temp(
            key,
            Preview {
                snapshot: Arc::downgrade(snap),
                id: id.into(),
                rows: rows.clone(),
                cut,
            },
        );
        (rows, cut)
    })
}

/// Set the Objects filter from another view (Domains), so a kind opens as a
/// filtered list instead of a duplicated table.
pub(crate) fn objects_set_filter(ui: &egui::Ui, needle: &str) {
    ui.ctx()
        .data_mut(|d| d.insert_temp(filter_id(), needle.to_string()));
}

fn filter_id() -> egui::Id {
    egui::Id::unique("objects-filter")
}

/// Field columns shown for company rows: the union of their field names,
/// sorted, capped so a wide export cannot push the table off screen.
const COMPANY_COLUMNS: usize = 6;

fn company_columns(rows: &[physis_runtime::company::CompanyRow]) -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for row in rows {
        names.extend(row.fields.keys().cloned());
    }
    names.into_iter().take(COMPANY_COLUMNS).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IntentChip {
    WhatIsThis,
    WhatChanged,
    AsOfDate,
    WhatDontWeKnow,
    WhatElseMightBeSame,
    WhatWouldChangeIfRemoved,
}

impl IntentChip {
    fn label(self) -> &'static str {
        match self {
            Self::WhatIsThis => "What is this?",
            Self::WhatChanged => "What changed?",
            Self::AsOfDate => "What did we know on <date>?",
            Self::WhatDontWeKnow => "What don't we know?",
            Self::WhatElseMightBeSame => "What else might be the same?",
            Self::WhatWouldChangeIfRemoved => "What would change if we removed this?",
        }
    }
}

#[derive(Clone)]
struct ErCandidates {
    snapshot: Weak<physis_query::Snapshot>,
    id: String,
    pairs: Vec<physis_query::er::CandidatePair>,
}

fn er_candidates_for(
    ctx: &egui::Context,
    snap: &Arc<physis_query::Snapshot>,
    id: &str,
) -> Vec<physis_query::er::CandidatePair> {
    ctx.data_mut(|data| {
        let key = egui::Id::unique(("objects-er-candidates", id));
        if let Some(old) = data.get_temp::<ErCandidates>(key) {
            if old.id == id
                && old
                    .snapshot
                    .upgrade()
                    .is_some_and(|s| Arc::ptr_eq(&s, snap))
            {
                return old.pairs.clone();
            }
        }
        let report = physis_query::er::candidates_report(snap.as_ref(), 0.0);
        let pairs: Vec<_> = report
            .pairs
            .into_iter()
            .filter(|p| p.a == id || p.b == id)
            .collect();
        data.insert_temp(
            key,
            ErCandidates {
                snapshot: Arc::downgrade(snap),
                id: id.to_string(),
                pairs: pairs.clone(),
            },
        );
        pairs
    })
}

fn proof_line(app: &GuiApp, view_snap: &physis_query::Snapshot) -> String {
    let s = app.as_of.unwrap_or_else(|| {
        app.rt
            .as_ref()
            .and_then(|rt| rt.snap.observations.iter().map(|o| o.seq).max())
            .unwrap_or(0)
    });
    format!(
        "answered from {} observations + {} edges, as of seq {s}",
        view_snap.observations.len(),
        view_snap.edges.len()
    )
}

fn intent_active_id(entity_id: &str) -> egui::Id {
    egui::Id::unique(("objects-intent-active", entity_id))
}

fn bio_scroll_id(entity_id: &str) -> egui::Id {
    egui::Id::unique(("objects-bio-scroll", entity_id))
}

pub fn objects(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Objects");
    if let Some(cut) = app.as_of {
        ui.label(crate::theme::muted(&format!(
            "as of seq {cut} — the world as it stood, not now"
        )));
        ui.separator();
    }
    ui.separator();
    let Some(rt_snap) = app.rt.as_ref().map(|rt| rt.snap.clone()) else {
        ui.label(crate::theme::muted(
            "no world loaded — objects have no data; open a tree first",
        ));
        return;
    };
    let snap = rt_snap.as_ref();

    // Company rows are typed; every other kind keeps the generic list.
    let company = physis_runtime::company::read_model(snap, 500);
    let company_by_id: BTreeMap<&str, &physis_runtime::company::CompanyRow> = company
        .rows
        .iter()
        .map(|row| (row.id.as_str(), row))
        .collect();
    let columns = company_columns(&company.rows);

    let mut needle = ui
        .ctx()
        .data_mut(|d| d.get_temp::<String>(filter_id()).unwrap_or_default());
    ui.horizontal(|ui| {
        let response = ui.add(
            egui::TextEdit::singleline(&mut needle)
                .hint_text("filter by id substring")
                .desired_width(300.0),
        );
        if response.changed() {
            ui.ctx()
                .data_mut(|d| d.insert_temp(filter_id(), needle.clone()));
        }
    });

    // shortcut: list layout is linear in matches; virtualize before large-world UI acceptance.
    let groups = grouped(snap, &needle);
    let shown: usize = groups.values().map(Vec::len).sum();
    ui.label(crate::theme::muted(&format!(
        "{shown} of {} object(s) · {} kind(s)",
        snap.entities.len(),
        groups.len()
    )));
    ui.separator();

    let mut selected = app.workspace.selection.clone();
    let mut click: Option<String> = None;
    egui::ScrollArea::vertical()
        .id_salt("objects-list")
        .max_height(320.0)
        .show(ui, |ui| {
            if groups.is_empty() {
                crate::theme::empty_state(
                    ui,
                    "no objects match this world and filter",
                    Some("clear the filter, or run `physis observe .`"),
                );
                return;
            }
            for (kind, ids) in &groups {
                crate::theme::section_head(
                    ui,
                    &format!("{kind} · {}", ids.len()),
                    crate::theme::ACCENT,
                );
                if physis_runtime::company::COMPANY_KINDS.contains(&kind.as_str())
                    && !columns.is_empty()
                {
                    egui::Grid::new(("objects-company", kind))
                        .striped(true)
                        .show(ui, |ui| {
                            ui.label(crate::theme::muted("id"));
                            ui.label(crate::theme::muted("label"));
                            for column in &columns {
                                ui.label(crate::theme::muted(column));
                            }
                            ui.end_row();
                            for id in ids {
                                let row = company_by_id.get(id.as_str());
                                let is_selected = selected.as_deref() == Some(id.as_str());
                                if ui.selectable_label(is_selected, id.as_str()).clicked() {
                                    click = Some(id.clone());
                                }
                                ui.label(row.and_then(|row| row.label.as_deref()).unwrap_or("—"));
                                for column in &columns {
                                    ui.label(
                                        row.and_then(|row| row.fields.get(column))
                                            .map(String::as_str)
                                            .unwrap_or("—"),
                                    );
                                }
                                ui.end_row();
                            }
                        });
                    continue;
                }
                for id in ids {
                    let is_selected = selected.as_deref() == Some(id.as_str());
                    if ui.selectable_label(is_selected, id.as_str()).clicked() {
                        click = Some(id.clone());
                    }
                }
            }
        });

    if company.truncated {
        ui.label(crate::theme::muted(
            "company table truncated — first 500 typed row(s) shown",
        ));
    }

    if click.is_some() {
        selected = click.clone();
    }

    ui.separator();
    let selected_entity = selected
        .as_deref()
        .and_then(|id| snap.entities.get(id).cloned());
    match selected_entity {
        None => {
            ui.label(crate::theme::muted(
                "select an object to see its id, kind and mentions",
            ));
        }
        Some(entity) => {
            let entity_id = entity.id.0.clone();
            let view_snap = app.view_snap();
            let er_pairs = er_candidates_for(ui.ctx(), &view_snap, &entity_id);
            let active_key = intent_active_id(&entity_id);
            let mut active = ui
                .ctx()
                .data_mut(|d| d.get_temp::<IntentChip>(active_key))
                .unwrap_or(IntentChip::WhatIsThis);
            if active == IntentChip::WhatElseMightBeSame && er_pairs.is_empty() {
                active = IntentChip::WhatIsThis;
            }

            let er_reason = if er_pairs.is_empty() {
                Some("no duplicate candidates name this object")
            } else {
                None
            };

            ui.horizontal_wrapped(|ui| {
                ui.label(crate::theme::muted("Ask:"));
                if ui.button(IntentChip::WhatIsThis.label()).clicked() {
                    active = IntentChip::WhatIsThis;
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(bio_scroll_id(&entity_id), true));
                }
                if ui
                    .button(IntentChip::WhatChanged.label())
                    .on_hover_text(
                        "opens Diff & Action; world diff is global (not scoped to this object)",
                    )
                    .clicked()
                {
                    active = IntentChip::WhatChanged;
                    app.jump_tab(Tab::Diff);
                }
                ui.add_enabled(false, egui::Button::new(IntentChip::AsOfDate.label()))
                    .on_disabled_hover_text(
                        "as-of is a CLI surface today — physis bitemporal --valid <date>",
                    );
                ui.add_enabled(false, egui::Button::new(IntentChip::WhatDontWeKnow.label()))
                    .on_disabled_hover_text("ignorance is not exposed in the GUI today");
                if let Some(reason) = er_reason {
                    ui.add_enabled(
                        false,
                        egui::Button::new(IntentChip::WhatElseMightBeSame.label()),
                    )
                    .on_disabled_hover_text(reason);
                } else if ui
                    .button(IntentChip::WhatElseMightBeSame.label())
                    .on_hover_text(format!(
                        "{} candidate pair(s) touch this object",
                        er_pairs.len()
                    ))
                    .clicked()
                {
                    active = IntentChip::WhatElseMightBeSame;
                }
                ui.add_enabled(
                    false,
                    egui::Button::new(IntentChip::WhatWouldChangeIfRemoved.label()),
                )
                .on_disabled_hover_text("what-if is not exposed in the GUI today");
            });

            // Subtext for disabled chips (honest reasons, always visible/testable).
            let mut disabled_reasons: Vec<&str> = vec![
                "as-of is a CLI surface today — physis bitemporal --valid <date>",
                "ignorance is not exposed in the GUI today",
            ];
            if let Some(reason) = er_reason {
                disabled_reasons.push(reason);
            }
            disabled_reasons.push("what-if is not exposed in the GUI today");
            ui.label(crate::theme::muted(&disabled_reasons.join(" · ")));

            ui.ctx().data_mut(|d| d.insert_temp(active_key, active));

            ui.label(crate::theme::muted(&proof_line(app, view_snap.as_ref())));

            if active == IntentChip::WhatElseMightBeSame && !er_pairs.is_empty() {
                crate::theme::section_head(ui, "possible duplicates", crate::theme::ACCENT);
                for pair in &er_pairs {
                    let other = if pair.a == entity_id {
                        pair.b.as_str()
                    } else {
                        pair.a.as_str()
                    };
                    ui.monospace(format!("{other}  (score {:.2}, heuristic)", pair.score));
                    for reason in &pair.reasons {
                        ui.label(crate::theme::muted(&format!("  - {reason}")));
                    }
                }
                ui.separator();
            }

            crate::theme::section_head(ui, "selected", crate::theme::ACCENT);
            ui.monospace(entity.id.0.as_str());
            ui.label(format!("kind: {}", entity.kind));
            if !entity.label.is_empty() && entity.label != entity.id.0 {
                ui.label(format!("label: {}", entity.label));
            }
            if let Some(row) = company_by_id.get(entity.id.0.as_str()) {
                crate::theme::section_head(ui, "fields", crate::theme::INK_FAINT);
                for (name, value) in &row.fields {
                    ui.monospace(format!("{name}: {value}"));
                }
                ui.label(crate::theme::muted(&format!(
                    "report #{} · {}:{}",
                    row.seq,
                    row.path.as_deref().unwrap_or("?"),
                    row.line
                        .map(|line| line.to_string())
                        .unwrap_or_else(|| "?".into())
                )));
            }
            let (rows, cut) = preview(ui.ctx(), &rt_snap, &entity.id.0);
            let scroll_bio = ui
                .ctx()
                .data_mut(|d| d.get_temp::<bool>(bio_scroll_id(&entity_id)))
                .unwrap_or(false);
            if scroll_bio {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(bio_scroll_id(&entity_id), false));
            }
            ui.label(crate::theme::muted(&format!("{} mention(s)", rows.len())));
            egui::ScrollArea::vertical()
                .id_salt("objects-mentions")
                .max_height(200.0)
                .show(ui, |ui| {
                    if scroll_bio {
                        ui.scroll_to_cursor(Some(egui::Align::Min));
                    }
                    for row in &rows {
                        ui.monospace(row.as_str());
                    }
                });
            if cut {
                ui.label(crate::theme::muted(&format!(
                    "truncated — first {MENTION_LIMIT} mentions shown"
                )));
            }
        }
    }

    if let Some(id) = click {
        app.select(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_preview_invalidates_when_snapshot_changes() {
        let ctx = egui::Context::default();
        let mut snap = physis_query::Snapshot::default();
        let id = "geo:provider:quakes:event";
        snap.entities.insert(
            id.into(),
            physis_query::Entity {
                id: physis_kernel::EntityId(id.into()),
                kind: "geo".into(),
                label: "event".into(),
                evidence: vec![1],
            },
        );
        let mut observation =
            physis_kernel::Observation::new("geo:provider", id).with_body("first");
        observation.seq = 1;
        snap.observations.push(observation);
        let first = Arc::new(snap.clone());
        assert!(preview(&ctx, &first, id).0[0].contains("first"));
        assert_eq!(Arc::strong_count(&first), 1);
        snap.observations[0].body = "changed".into();
        let second = Arc::new(snap);
        assert!(preview(&ctx, &second, id).0[0].contains("changed"));
        assert_eq!(Arc::strong_count(&second), 1);
    }

    #[test]
    fn provenance_uses_exact_evidence_not_substring_mentions() {
        let mut snap = physis_query::Snapshot::default();
        let id = "file:src/lib.rs";
        snap.entities.insert(
            id.into(),
            physis_query::Entity {
                id: physis_kernel::EntityId(id.into()),
                kind: "file".into(),
                label: "lib.rs".into(),
                evidence: vec![42],
            },
        );
        let mut unrelated = physis_kernel::Observation::new("test", "file:src/lib.rs.bak")
            .with_body("a note mentioning file:src/lib.rs.bak");
        unrelated.seq = 7;
        let mut evidence = physis_kernel::Observation::new("scan", "source-specific-subject")
            .with_body("exact supporting record");
        evidence.seq = 42;
        snap.observations = vec![unrelated, evidence];
        let (rows, cut) = mentions(&snap, id, 50);
        // the biography format: seq, kind (evidence — it supports the
        // entity without naming it), source, body. The .bak observation is
        // a substring mention only and must stay out.
        assert_eq!(rows, vec!["#42 evidence  scan: exact supporting record"]);
        assert!(!cut);
        assert!(
            !rows.iter().any(|r| r.contains("bak")),
            "substring mention excluded"
        );
        // a zero limit hides the record but must say so: the truncation
        // marker is the honest surface, not silence
        let (rows, cut) = mentions(&snap, id, 0);
        assert_eq!(rows, vec!["… truncated: 0 of 1 entries"], "rows: {rows:?}");
        assert!(cut);
    }

    #[test]
    fn company_columns_are_sorted_unique_and_capped() {
        let row = |fields: &[(&str, &str)]| physis_runtime::company::CompanyRow {
            id: "supplier:crm_a:S-01".into(),
            kind: "supplier".into(),
            label: None,
            fields: fields
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            seq: 1,
            path: None,
            line: None,
        };
        let columns = super::company_columns(&[
            row(&[("lead_days", "12"), ("label", "Acme")]),
            row(&[("lead_days", "35"), ("region", "eu")]),
        ]);
        assert_eq!(columns, vec!["label", "lead_days", "region"]);
        let mut wide = row(&[]);
        wide.fields = (0..9)
            .map(|index| (format!("f{index}"), "v".to_string()))
            .collect();
        assert_eq!(
            super::company_columns(&[wide]).len(),
            super::COMPANY_COLUMNS,
            "a wide export pushed past the column cap"
        );
    }
}
