//! Concept evolution: how one term is used across passages, and what changed.
//!
//! Two halves, both deterministic:
//! - [`SemanticDelta::detect`] fills the existing delta contract (the crate had
//!   only `no_semantic_change`, i.e. a detector with no detector).
//! - [`concept_history`] reads the `document:` passages already in the world,
//!   orders them by first observation, and pairs consecutive contexts with a
//!   delta that keeps both provenance seqs.
//!
//! Nothing here decides what a concept *means*. It reports where the use of the
//! term changed, with the passages that changed it, so a reader can disagree.

use physis_query::Snapshot;

use crate::{
    EntityChangeType, EntityDelta, ModalityDelta, PolarityDelta, QuantityDelta, QuantityDirection,
    ScopeDelta, SemanticDelta,
};

/// Words that flip a claim's polarity.
const NEGATORS: &[&str] = &[
    "not",
    "no",
    "never",
    "none",
    "without",
    "cannot",
    "nor",
    "neither",
    "fails",
    "fail",
    "forbidden",
    "prohibited",
];

/// Words that widen a claim's scope.
const WIDENERS: &[&str] = &[
    "all", "every", "any", "always", "entire", "each", "whenever",
];

/// Words that narrow a claim's scope.
const NARROWERS: &[&str] = &[
    "only", "some", "unless", "except", "one", "single", "specific", "solely", "just",
];

const OBLIGATION: &[&str] = &[
    "must",
    "shall",
    "required",
    "requires",
    "mandatory",
    "always",
];
const PERMISSION: &[&str] = &["may", "can", "could", "might", "optional", "allowed"];

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '-' || c == '_'))
        .filter(|w| !w.is_empty())
        .map(|w| w.to_ascii_lowercase())
        .collect()
}

fn has_any(text: &str, set: &[&str]) -> bool {
    let w = words(text);
    set.iter().any(|s| w.iter().any(|x| x == s))
}

fn first_number(text: &str) -> Option<f32> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .filter(|s| !s.is_empty() && s.parse::<f32>().is_ok())
        .find_map(|s| s.parse::<f32>().ok())
}

fn capitalized(text: &str) -> Vec<String> {
    text.split_whitespace()
        .skip(1) // the first word is capitalised by grammar, not by naming
        .filter(|w| w.chars().next().is_some_and(|c| c.is_uppercase()))
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_string())
        .filter(|w| w.chars().count() > 1)
        .collect()
}

impl SemanticDelta {
    /// Compare two passages mentioning the same concept.
    ///
    /// Deterministic and lexical: every leg is a word list, so this reports
    /// what the text did, not what the author meant. `semantic_distance` is
    /// 1 - token Jaccard, which is 0.0 for the same words in another order.
    pub fn detect(source_node: impl Into<String>, old: &str, new: &str) -> Self {
        let old_words = words(old);
        let new_words = words(new);
        let added: Vec<String> = {
            let mut v: Vec<String> = new_words
                .iter()
                .filter(|w| !old_words.contains(w))
                .cloned()
                .collect();
            v.sort();
            v.dedup();
            v
        };
        let removed: Vec<String> = {
            let mut v: Vec<String> = old_words
                .iter()
                .filter(|w| !new_words.contains(w))
                .cloned()
                .collect();
            v.sort();
            v.dedup();
            v
        };
        let union: std::collections::BTreeSet<&String> =
            old_words.iter().chain(new_words.iter()).collect();
        let intersection = old_words.iter().filter(|w| new_words.contains(w)).count();
        let jaccard = if union.is_empty() {
            1.0
        } else {
            intersection as f32 / union.len() as f32
        };

        let old_polarity = has_any(old, NEGATORS);
        let new_polarity = has_any(new, NEGATORS);
        let polarity_change = if old_polarity == new_polarity {
            None
        } else if new_polarity {
            Some(PolarityDelta::Negated)
        } else {
            Some(PolarityDelta::Flipped)
        };

        let old_wide = has_any(old, WIDENERS);
        let old_narrow = has_any(old, NARROWERS);
        let new_wide = has_any(new, WIDENERS);
        let new_narrow = has_any(new, NARROWERS);
        let scope_change = match (old_wide, old_narrow, new_wide, new_narrow) {
            (_, _, true, true) => Some(ScopeDelta::Shifted),
            (false, _, true, _) => Some(ScopeDelta::Widened),
            (_, false, _, true) => Some(ScopeDelta::Narrowed),
            _ => None,
        };

        let modality_change = {
            let old_obl = has_any(old, OBLIGATION);
            let new_obl = has_any(new, OBLIGATION);
            let old_perm = has_any(old, PERMISSION);
            let new_perm = has_any(new, PERMISSION);
            if (old_obl, old_perm) == (new_obl, new_perm) {
                None
            } else {
                Some(ModalityDelta::Changed)
            }
        };

        let quantity_change = match (first_number(old), first_number(new)) {
            (Some(a), Some(b)) if (a - b).abs() > f32::EPSILON => Some(QuantityDelta {
                old_value: a,
                new_value: b,
                direction: if b > a {
                    QuantityDirection::Increase
                } else {
                    QuantityDirection::Decrease
                },
            }),
            (None, Some(b)) => Some(QuantityDelta {
                old_value: 0.0,
                new_value: b,
                direction: QuantityDirection::New,
            }),
            _ => None,
        };

        let mut entity_changes = Vec::new();
        for name in capitalized(new) {
            if !capitalized(old).contains(&name) {
                entity_changes.push(EntityDelta {
                    entity_type: "named".into(),
                    old_value: String::new(),
                    new_value: name,
                    change_type: EntityChangeType::Addition,
                });
            }
        }
        for name in capitalized(old) {
            if !capitalized(new).contains(&name) {
                entity_changes.push(EntityDelta {
                    entity_type: "named".into(),
                    old_value: name,
                    new_value: String::new(),
                    change_type: EntityChangeType::Removal,
                });
            }
        }

        let obligations = |text: &str| -> Vec<String> {
            text.split('.')
                .filter(|s| has_any(s, OBLIGATION) || has_any(s, NARROWERS))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        let old_constraints = obligations(old);
        let new_constraints = obligations(new);
        let removed_constraints: Vec<String> = old_constraints
            .iter()
            .filter(|c| !new_constraints.contains(c))
            .cloned()
            .collect();
        let added_constraints: Vec<String> = new_constraints
            .iter()
            .filter(|c| !old_constraints.contains(c))
            .cloned()
            .collect();

        Self {
            source_node: source_node.into(),
            lexical: crate::LexicalDiff {
                char_change_count: old.chars().count().abs_diff(new.chars().count()),
                word_change_count: added.len() + removed.len(),
                is_formatting_only: added.is_empty() && removed.is_empty(),
                new_words: added.clone(),
                removed_words: removed.clone(),
            },
            proposition_changed: !added.is_empty() || !removed.is_empty(),
            scope_change,
            polarity_change,
            quantity_change,
            modality_change,
            entity_changes,
            relation_changes: Vec::new(),
            old_claims: old_constraints,
            new_claims: new_constraints,
            removed_constraints,
            added_constraints,
            semantic_distance: 1.0 - jaccard,
            // Every leg above is a deterministic word comparison; the number is
            // confidence in the *comparison*, not in the meaning it suggests.
            confidence: 1.0,
        }
    }
}

/// One passage's use of a concept, and what changed since the passage before.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ConceptStep {
    /// `document:<path>::<anchor>` — the world object, not a copy of the text.
    pub passage: String,
    /// First observation seq that saw this passage.
    pub seq: u64,
    pub text: String,
    /// `None` for the first passage: there is nothing to have changed from.
    pub delta: Option<SemanticDelta>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ConceptHistory {
    pub concept: String,
    pub steps: Vec<ConceptStep>,
    /// Steps whose polarity flipped or was negated relative to the previous use.
    pub contradictions: usize,
    /// Document entities read, including the ones that did not mention it.
    pub documents_scanned: usize,
}

impl ConceptHistory {
    /// Did the term's use change at all across the passages that mention it?
    pub fn changed(&self) -> bool {
        self.steps.iter().any(|s| {
            s.delta
                .as_ref()
                .is_some_and(|d| d.proposition_changed || d.semantic_distance > 0.0)
        })
    }
}

/// True when `text` mentions `needle` as a word (or word sequence), not as a
/// substring of a longer word: "run" must not match "runner".
pub fn mentions(text: &str, needle: &str) -> bool {
    let needle = needle.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    let hay = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = hay[from..].find(&needle) {
        let start = from + i;
        let end = start + needle.len();
        let before_ok = start == 0
            || !hay[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let after_ok = end == hay.len()
            || !hay[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

/// Every passage in the world that mentions `concept`, in observation order.
///
/// A passage's text comes from the `doc:` observation that produced it; when
/// that observation is not in this snapshot (an older log), the entity label —
/// the same prose flattened to one line — is used instead, and the step says so
/// only by carrying that shorter text.
pub fn concept_history(snap: &Snapshot, concept: &str) -> ConceptHistory {
    let mut documents_scanned = 0usize;
    let mut found: Vec<(u64, String, String)> = Vec::new();
    for entity in snap.entities.values() {
        if entity.kind != "document" {
            continue;
        }
        documents_scanned += 1;
        let first_seq = entity.evidence.iter().copied().min().unwrap_or(0);
        let text = snap
            .observations
            .iter()
            .find(|o| o.seq == first_seq && o.source.0 == "doc")
            .map(|o| o.body.clone())
            .unwrap_or_else(|| entity.label.clone());
        if mentions(&text, concept) || mentions(&entity.label, concept) {
            found.push((first_seq, entity.id.0.clone(), text));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));

    let mut history = ConceptHistory {
        concept: concept.to_string(),
        documents_scanned,
        ..Default::default()
    };
    let mut previous: Option<String> = None;
    for (seq, passage, text) in found {
        let delta = previous
            .as_deref()
            .map(|old| SemanticDelta::detect(passage.clone(), old, &text));
        if delta.as_ref().is_some_and(|d| {
            matches!(
                d.polarity_change,
                Some(PolarityDelta::Negated) | Some(PolarityDelta::Flipped)
            )
        }) {
            history.contradictions += 1;
        }
        history.steps.push(ConceptStep {
            passage,
            seq,
            text: text.clone(),
            delta,
        });
        previous = Some(text);
    }
    history
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::Observation;
    use physis_query::Entity;

    #[test]
    fn mentions_needs_a_word_boundary() {
        assert!(mentions("the runner is fast", "runner"));
        assert!(mentions("a run() call", "run"));
        assert!(!mentions("the runner is fast", "run"));
        assert!(!mentions("anything", ""));
        assert!(mentions("Line\nbreaks", "line"));
    }

    /// The delta crate had only `no_semantic_change`; this is the detector it
    /// implies. Each leg is asserted so a silent no-op cannot hide behind the
    /// `SemanticDelta` struct.
    #[test]
    fn detect_reports_a_reversal_in_polarity() {
        let d = SemanticDelta::detect("p", "the cache must be used", "the cache must not be used");
        assert_eq!(d.polarity_change, Some(PolarityDelta::Negated));
        assert!(d.proposition_changed);
        assert!(d.semantic_distance > 0.0);
    }

    #[test]
    fn detect_reports_scope_narrowing_and_widening() {
        let narrowed =
            SemanticDelta::detect("p", "every request is logged", "only errors are logged");
        assert!(matches!(
            narrowed.scope_change,
            Some(ScopeDelta::Narrowed) | Some(ScopeDelta::Shifted)
        ));
        let widened =
            SemanticDelta::detect("p", "only the lead may merge", "any reviewer may merge");
        assert_eq!(widened.scope_change, Some(ScopeDelta::Widened));
    }

    #[test]
    fn detect_reports_quantity_and_modality() {
        let d = SemanticDelta::detect("p", "retry 3 times", "retry 5 times");
        let q = d.quantity_change.expect("quantity leg");
        assert_eq!((q.old_value, q.new_value), (3.0, 5.0));
        assert_eq!(q.direction, QuantityDirection::Increase);

        let m = SemanticDelta::detect("p", "the field may be empty", "the field must be empty");
        assert_eq!(m.modality_change, Some(ModalityDelta::Changed));
    }

    #[test]
    fn identical_text_is_not_a_change() {
        let d = SemanticDelta::detect("p", "same words here", "same words here");
        assert!(!d.proposition_changed);
        assert_eq!(d.semantic_distance, 0.0);
        assert!(d.polarity_change.is_none());
    }

    fn doc(snap: &mut Snapshot, id: &str, seq: u64, body: &str) {
        snap.entities.insert(
            id.to_string(),
            Entity {
                id: physis_kernel::EntityId(id.to_string()),
                kind: "document".into(),
                label: body.split_whitespace().collect::<Vec<_>>().join(" "),
                evidence: vec![seq],
            },
        );
        snap.observations.push(
            Observation::new("doc", format!("doc:{}", id.trim_start_matches("document:")))
                .with_body(body),
        );
    }

    #[test]
    fn concept_history_is_ordered_and_pairs_every_later_passage() {
        let mut snap = Snapshot::default();
        snap.observations.clear();
        doc(
            &mut snap,
            "document:a.pdf::p1.1",
            3,
            "The cortex must cache results.",
        );
        doc(
            &mut snap,
            "document:a.pdf::p2.1",
            7,
            "The cortex must not cache results without consent.",
        );
        doc(
            &mut snap,
            "document:b.pdf::p1.1",
            9,
            "Unrelated paragraph about printers.",
        );
        // Observation seqs align with entity evidence for the lookup path.
        for (i, o) in snap.observations.iter_mut().enumerate() {
            o.seq = [3u64, 7, 9][i];
        }

        let h = concept_history(&snap, "cortex");
        assert_eq!(h.steps.len(), 2, "only the two passages mentioning it");
        assert_eq!(h.steps[0].seq, 3);
        assert!(
            h.steps[0].delta.is_none(),
            "first use has nothing to differ from"
        );
        let second = h.steps[1].delta.as_ref().expect("second gets a delta");
        assert_eq!(second.polarity_change, Some(PolarityDelta::Negated));
        assert_eq!(h.contradictions, 1);
        assert!(h.changed());
        assert_eq!(h.documents_scanned, 3);
    }

    #[test]
    fn a_concept_nobody_mentions_is_an_empty_history_not_an_error() {
        let mut snap = Snapshot::default();
        doc(&mut snap, "document:x::p1.1", 1, "words about a topic");
        let h = concept_history(&snap, "absent");
        assert!(h.steps.is_empty());
        assert!(!h.changed());
    }
}
