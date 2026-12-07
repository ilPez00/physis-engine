//! Composition discovery: Object A × Object B × World → available operations.
//!
//! Pure over a [`Snapshot`]: no IO, no model, no second store. The one rule
//! this module enforces is honesty of evidence — every reported fact carries
//! the class that established it:
//!
//! - [`EvidenceClass::Graph`] — a canonical id resolved in the snapshot;
//! - [`EvidenceClass::Lexical`] — both texts share a token (a lexical fact,
//!   never a semantic one);
//! - [`EvidenceClass::Temporal`] — observation order drawn from the log.
//!
//! Tokens that look like canonical ids but do not resolve are reported as
//! `unresolved` rather than dropped or guessed at. A relationship is never
//! invented to make the surface look intelligent.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::engine::Snapshot;

/// Class of evidence behind one reported operation or fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceClass {
    /// A canonical id resolved in the snapshot.
    Graph,
    /// A shared token between two texts. Lexical, not semantic.
    Lexical,
    /// Order drawn from observation sequence numbers. Not wall time.
    Temporal,
}

impl EvidenceClass {
    pub fn label(self) -> &'static str {
        match self {
            EvidenceClass::Graph => "graph",
            EvidenceClass::Lexical => "lexical",
            EvidenceClass::Temporal => "temporal",
        }
    }
}

/// One side of a composition: a display label, its text, and pinned ids.
///
/// `ids` are explicit pins (a notebook `Ref` cell). Ids written inside `text`
/// are additionally scanned; both sets are only ever reported when they
/// resolve in the snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeInput {
    pub label: String,
    pub text: String,
    #[serde(default)]
    pub ids: Vec<String>,
}

impl ComposeInput {
    pub fn new(label: impl Into<String>, text: impl Into<String>, ids: Vec<String>) -> Self {
        Self {
            label: label.into(),
            text: text.into(),
            ids,
        }
    }
}

/// One operation offered by a composition. `mutates` marks operations that
/// change the notebook; a surface must preview and confirm those.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeOp {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub evidence: EvidenceClass,
    pub mutates: bool,
}

/// Lexical overlap of two texts, each list sorted and bounded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LexicalOverlap {
    pub shared: Vec<String>,
    pub only_a: Vec<String>,
    pub only_b: Vec<String>,
}

/// The discovered composition. `ops` order is deterministic (stable sort by
/// op id), so every surface renders the same list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeReport {
    /// Both inputs are the same object (same non-empty resolved id set): the
    /// selection collapses to one identity.
    pub same_object: bool,
    pub a: ComposeInput,
    pub b: ComposeInput,
    /// Ids resolved in the snapshot on both sides (graph evidence).
    pub shared_refs: Vec<String>,
    pub lexical: LexicalOverlap,
    /// Id-shaped tokens that did not resolve. Reported, never dropped.
    pub unresolved: Vec<String>,
    pub ops: Vec<ComposeOp>,
}

impl ComposeReport {
    /// Plain-text rendering for terminals (CLI, store-free snapshots). The
    /// HUD pane renders structured rows from the same report; both show the
    /// same facts in the same order.
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("compose: {} × {}\n", self.a.label, self.b.label));
        if self.same_object {
            out.push_str("same object: selection collapses to one identity\n");
        }
        if !self.shared_refs.is_empty() {
            out.push_str(&format!(
                "shared refs (graph): {}\n",
                self.shared_refs.join(", ")
            ));
        }
        if !self.lexical.shared.is_empty() {
            out.push_str(&format!(
                "shared terms (lexical): {}\n",
                self.lexical.shared.join(", ")
            ));
        }
        if !self.unresolved.is_empty() {
            out.push_str(&format!(
                "unresolved ids (not in world): {}\n",
                self.unresolved.join(", ")
            ));
        }
        out.push_str("operations:\n");
        for op in &self.ops {
            out.push_str(&format!(
                "  [{}] {}{} — {}\n",
                op.evidence.label(),
                op.id,
                if op.mutates { " (needs confirm)" } else { "" },
                op.detail
            ));
        }
        out
    }
}

/// Longest a word must be to count as a lexical term.
const MIN_TERM: usize = 4;
/// Cap on each lexical list so a huge note cannot flood a report.
const MAX_TERMS: usize = 64;

/// Tokens that look like canonical ids (`kind:key`), preserving order.
fn id_shaped_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in
        text.split(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '(' || c == ')')
    {
        let tok = raw.trim_matches(|c: char| {
            matches!(
                c,
                '.' | '!' | '?' | '"' | '\'' | '`' | '*' | '_' | '[' | ']' | '{' | '}'
            )
        });
        let Some((kind, key)) = tok.split_once(':') else {
            continue;
        };
        let kind_ok = !kind.is_empty()
            && kind
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
        if kind_ok && !key.is_empty() && !tok.contains(' ') {
            out.push(tok.to_string());
        }
    }
    out
}

/// Resolved canonical ids for one input: explicit pins plus id-shaped tokens
/// in the text that exist in the snapshot, sorted and deduped.
fn resolved_ids(input: &ComposeInput, snap: &Snapshot) -> Vec<String> {
    let mut set = BTreeSet::new();
    for id in input.ids.iter().chain(id_shaped_tokens(&input.text).iter()) {
        if snap.entities.contains_key(id) {
            set.insert(id.clone());
        }
    }
    set.into_iter().collect()
}

/// Id-shaped tokens that did not resolve.
fn unresolved_ids(input: &ComposeInput, snap: &Snapshot) -> Vec<String> {
    let mut set = BTreeSet::new();
    for id in id_shaped_tokens(&input.text) {
        if !snap.entities.contains_key(&id) {
            set.insert(id);
        }
    }
    set.into_iter().collect()
}

/// Lexical terms of a text: lowercase alphanumeric words, min length, deduped.
fn terms(text: &str) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        if word.len() < MIN_TERM {
            continue;
        }
        let lower = word.to_lowercase();
        if lower.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        set.insert(lower);
    }
    set
}

fn capped(set: &BTreeSet<String>) -> Vec<String> {
    set.iter().take(MAX_TERMS).cloned().collect()
}

/// Max observation sequence in an entity's evidence, if it exists.
fn last_evidence_seq(snap: &Snapshot, id: &str) -> Option<u64> {
    snap.entities
        .get(id)
        .and_then(|e| e.evidence.iter().max().copied())
}

/// Discover the operations two objects support.
///
/// Deterministic and offline. See the module docs for the evidence contract.
pub fn compose(a: &ComposeInput, b: &ComposeInput, snap: &Snapshot) -> ComposeReport {
    let ids_a = resolved_ids(a, snap);
    let ids_b = resolved_ids(b, snap);
    let same_object = !ids_a.is_empty() && ids_a == ids_b;

    let shared_refs: Vec<String> = ids_a
        .iter()
        .filter(|id| ids_b.contains(id))
        .cloned()
        .collect();

    let ta = terms(&a.text);
    let tb = terms(&b.text);
    let lexical = LexicalOverlap {
        shared: capped(&ta.intersection(&tb).cloned().collect()),
        only_a: capped(&ta.difference(&tb).cloned().collect()),
        only_b: capped(&tb.difference(&ta).cloned().collect()),
    };

    let unresolved: Vec<String> = {
        let mut set: BTreeSet<String> = unresolved_ids(a, snap).into_iter().collect();
        set.extend(unresolved_ids(b, snap));
        set.into_iter().collect()
    };

    let mut ops: Vec<ComposeOp> = Vec::new();

    if same_object {
        // The selection collapses to one identity: inspect, and compare the
        // object against itself across revisions.
        ops.push(ComposeOp {
            id: "inspect".into(),
            title: "Inspect".into(),
            detail: format!("{} resolves to one identity: {}", a.label, ids_a.join(", ")),
            evidence: EvidenceClass::Graph,
            mutates: false,
        });
        ops.push(ComposeOp {
            id: "compare_revisions".into(),
            title: "Compare revisions".into(),
            detail: "same object selected twice — compare its revisions from history".into(),
            evidence: EvidenceClass::Graph,
            mutates: false,
        });
        ops.sort_by(|x, y| x.id.cmp(&y.id));
        return ComposeReport {
            same_object,
            a: a.clone(),
            b: b.clone(),
            shared_refs,
            lexical,
            unresolved,
            ops,
        };
    }

    if !shared_refs.is_empty() {
        ops.push(ComposeOp {
            id: "shared_refs".into(),
            title: "Shared references".into(),
            detail: format!("both resolve: {}", shared_refs.join(", ")),
            evidence: EvidenceClass::Graph,
            mutates: false,
        });
    }

    if !lexical.shared.is_empty() {
        ops.push(ComposeOp {
            id: "lexical_overlap".into(),
            title: "Shared terms".into(),
            detail: format!(
                "{} shared term(s), lexical only: {}",
                lexical.shared.len(),
                lexical.shared.join(", ")
            ),
            evidence: EvidenceClass::Lexical,
            mutates: false,
        });
    }

    // Observation order of the two primary pinned objects, when both exist.
    if let (Some(first_a), Some(first_b)) = (ids_a.first(), ids_b.first()) {
        if let (Some(seq_a), Some(seq_b)) = (
            last_evidence_seq(snap, first_a),
            last_evidence_seq(snap, first_b),
        ) {
            if seq_a != seq_b {
                let (before, after) = if seq_a < seq_b {
                    (seq_a, seq_b)
                } else {
                    (seq_b, seq_a)
                };
                ops.push(ComposeOp {
                    id: "temporal_order".into(),
                    title: "Observation order".into(),
                    detail: format!(
                        "last observed at seq {before} then seq {after} (log order, not wall time)"
                    ),
                    evidence: EvidenceClass::Temporal,
                    mutates: false,
                });
            }
        }
    }

    if !lexical.shared.is_empty() || !shared_refs.is_empty() {
        ops.push(ComposeOp {
            id: "merge".into(),
            title: "Merge into one note".into(),
            detail: "append one note's text to the other, keeping both cell identities".into(),
            evidence: EvidenceClass::Graph,
            mutates: true,
        });
    }

    ops.push(ComposeOp {
        id: "link".into(),
        title: "Record a link".into(),
        detail: "append a provenance observation relating the two, without changing either".into(),
        evidence: EvidenceClass::Graph,
        mutates: true,
    });

    ops.sort_by(|x, y| x.id.cmp(&y.id));

    ComposeReport {
        same_object,
        a: a.clone(),
        b: b.clone(),
        shared_refs,
        lexical,
        unresolved,
        ops,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Entity;
    use physis_kernel::EntityId;

    fn snap_with(ids: &[(&str, &str, u64)]) -> Snapshot {
        let mut snap = Snapshot::default();
        for (kind, key, seq) in ids {
            let id = EntityId::new(kind, key);
            snap.entities.insert(
                id.0.clone(),
                Entity {
                    id,
                    kind: (*kind).into(),
                    label: key.to_string(),
                    evidence: vec![*seq],
                },
            );
        }
        snap
    }

    #[test]
    fn shared_refs_require_snapshot_resolution() {
        let snap = snap_with(&[
            ("file", "src/a.rs", 1),
            ("file", "src/b.rs", 2),
            ("file", "shared.rs", 3),
        ]);
        let a = ComposeInput::new(
            "cell 0",
            "see file:src/a.rs and file:shared.rs and file:missing.rs",
            vec![],
        );
        let b = ComposeInput::new(
            "cell 1",
            "also file:src/b.rs and file:shared.rs and file:missing.rs",
            vec![],
        );
        let report = compose(&a, &b, &snap);
        assert_eq!(report.shared_refs, vec!["file:shared.rs"]);
        assert!(
            report.unresolved.contains(&"file:missing.rs".to_string()),
            "an id-shaped token that does not resolve is reported, not dropped: {:?}",
            report.unresolved
        );
        assert!(report
            .ops
            .iter()
            .any(|o| o.id == "shared_refs" && o.evidence == EvidenceClass::Graph));
    }

    #[test]
    fn lexical_overlap_is_labelled_lexical() {
        let snap = Snapshot::default();
        let a = ComposeInput::new("cell 0", "parser budget allocation", vec![]);
        let b = ComposeInput::new("cell 1", "parser budget overflow", vec![]);
        let report = compose(&a, &b, &snap);
        assert_eq!(report.lexical.shared, vec!["budget", "parser"]);
        assert!(report.lexical.only_a.contains(&"allocation".to_string()));
        assert!(report.lexical.only_b.contains(&"overflow".to_string()));
        let op = report
            .ops
            .iter()
            .find(|o| o.id == "lexical_overlap")
            .unwrap();
        assert_eq!(op.evidence, EvidenceClass::Lexical);
        assert!(!report.same_object);
        // No graph evidence invented from text overlap.
        assert!(report.shared_refs.is_empty());
    }

    #[test]
    fn same_object_collapses_and_offers_revision_compare() {
        let snap = snap_with(&[("file", "src/a.rs", 1)]);
        let a = ComposeInput::new("cell 0", "first note about file:src/a.rs", vec![]);
        let b = ComposeInput::new("cell 1", "second note about file:src/a.rs", vec![]);
        let report = compose(&a, &b, &snap);
        assert!(report.same_object);
        let ids: Vec<&str> = report.ops.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, vec!["compare_revisions", "inspect"]);
        assert!(report.ops.iter().all(|o| !o.mutates));
    }

    #[test]
    fn unresolved_only_notes_are_not_same_object() {
        let snap = Snapshot::default();
        let a = ComposeInput::new("cell 0", "nothing here", vec![]);
        let b = ComposeInput::new("cell 0", "nothing here", vec![]);
        let report = compose(&a, &b, &snap);
        assert!(
            !report.same_object,
            "no resolved identity means no collapse"
        );
    }

    #[test]
    fn temporal_order_uses_log_evidence() {
        let snap = snap_with(&[("file", "old.rs", 3), ("file", "new.rs", 9)]);
        let a = ComposeInput::new("c0", "file:old.rs", vec![]);
        let b = ComposeInput::new("c1", "file:new.rs", vec![]);
        let report = compose(&a, &b, &snap);
        let op = report
            .ops
            .iter()
            .find(|o| o.id == "temporal_order")
            .unwrap();
        assert_eq!(op.evidence, EvidenceClass::Temporal);
        assert!(op.detail.contains("seq 3 then seq 9"), "{}", op.detail);
    }

    #[test]
    fn merge_is_offered_only_on_real_overlap_and_mutates() {
        let snap = snap_with(&[("file", "src/a.rs", 1)]);
        let a = ComposeInput::new("c0", "notes about file:src/a.rs", vec![]);
        let b = ComposeInput::new("c1", "other", vec![]);
        let report = compose(&a, &b, &snap);
        assert!(
            !report.ops.iter().any(|o| o.id == "merge"),
            "{:?}",
            report.ops
        );
        // link is always available on distinct objects and mutates.
        let link = report.ops.iter().find(|o| o.id == "link").unwrap();
        assert!(link.mutates);
    }

    #[test]
    fn report_order_is_deterministic() {
        let snap = snap_with(&[("file", "src/a.rs", 1), ("file", "src/b.rs", 2)]);
        let a = ComposeInput::new("c0", "file:src/a.rs parser budget", vec![]);
        let b = ComposeInput::new("c1", "file:src/b.rs parser budget", vec![]);
        let one = compose(&a, &b, &snap);
        let two = compose(&a, &b, &snap);
        assert_eq!(one, two);
        let ids: Vec<&str> = one.ops.iter().map(|o| o.id.as_str()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted, "ops are stable-sorted by id");
    }
}
