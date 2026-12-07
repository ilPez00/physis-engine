//! Cross-source entity resolution — the Splink steal (emergence.md: "Don't
//! write this. Steal Splink's parameter model: blocking, m/u probabilities,
//! match weights, human review for the uncertain cluster. ER done wrong
//! poisons every downstream answer, and it's the one component where being
//! 90% right is worse than being 0% right.")
//!
//! What this module is: a candidate generator. It blocks entities that
//! share label tokens, scores each pair with transparent, named reasons,
//! and returns *proposals*. It never writes edges, never merges entities,
//! and never auto-resolves. The scores are heuristics and are labelled as
//! such everywhere they surface. Abbreviation expansion is a second,
//! labelled heuristic on top of the base token score. The human-review
//! queue is the output.

use crate::engine::Snapshot;
use serde::Serialize;

/// One proposed duplicate pair: scored, reasoned, and only a proposal.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CandidatePair {
    pub a: String,
    pub b: String,
    /// Heuristic match weight in [0,1]. NOT a probability — a rank order
    /// over transparent reasons. Labelled as a heuristic at every surface.
    pub score: f32,
    /// The named reasons that produced the score.
    pub reasons: Vec<String>,
}

/// The full ER pass: candidate pairs plus the honest accounting of what
/// blocking skipped. A block larger than `MAX_BLOCK` is skipped entirely
/// and counted — a common token (e.g. a project name) would otherwise
/// blow up quadratically, and silently capping inside a block would hide
/// which pairs were never considered.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ErReport {
    pub pairs: Vec<CandidatePair>,
    /// Blocks skipped for exceeding `MAX_BLOCK`.
    pub skipped_blocks: usize,
    /// Size of the largest skipped block (0 if none were skipped).
    pub largest_skipped_block: usize,
    /// `dir` entities excluded from candidacy entirely: containment is
    /// structure, not identity. Counted, never silent.
    pub dirs_excluded: usize,
}

/// Blocks larger than this are skipped and reported, not silently capped.
pub const MAX_BLOCK: usize = 100;

/// Tokens that carry grammar, never identity. Filtered before blocking;
/// the filtering is surfaced in reasons, never silent.
const STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "from", "that", "this", "are", "was", "into", "between", "not",
    "but", "its", "his", "her", "their",
];

/// Heuristic dictionary of common German/legal/business abbreviation
/// expansions. Keys are lowercase abbreviation tokens as emitted by
/// `tokens()`; values are expansion tokens (kept as-is, bypassing the
/// stopword filter). A heuristic dictionary, not a legal register.
const EXPANSIONS: &[(&str, &[&str])] = &[
    ("ag", &["aktiengesellschaft"]),
    ("ev", &["eingetragener", "verein"]),
    ("gbr", &["gesellschaft", "buergerlichen", "rechts"]),
    (
        "ggmbh",
        &["gemeinnuetzige", "gesellschaft", "beschraenkter", "haftung"],
    ),
    ("gmbh", &["gesellschaft", "beschraenkter", "haftung"]),
    ("kg", &["kommanditgesellschaft"]),
    ("mbh", &["mit", "beschraenkter", "haftung"]),
    ("ohg", &["offene", "handelsgesellschaft"]),
    ("ug", &["unternehmergesellschaft"]),
];

fn expansion_of(token: &str) -> Option<(&'static str, &'static [&'static str])> {
    EXPANSIONS
        .iter()
        .find_map(|(k, v)| if *k == token { Some((*k, *v)) } else { None })
}

fn expanded_set(
    raw: &[String],
    other_raw: &[String],
) -> (
    std::collections::BTreeSet<String>,
    Vec<(&'static str, &'static [&'static str])>,
) {
    let other: std::collections::BTreeSet<&str> = other_raw.iter().map(String::as_str).collect();
    let mut set: std::collections::BTreeSet<String> = raw.iter().cloned().collect();
    let mut abbrevs = Vec::new();
    let mut seen: std::collections::BTreeSet<&'static str> = Default::default();
    for t in raw {
        // Expand only abbreviations not present on the other side, so shared
        // abbreviation tokens alone (both sides abbreviated the same way) do
        // not inflate overlap; expansion bridges abbreviation-to-long-form.
        if other.contains(t.as_str()) {
            continue;
        }
        if let Some((k, exp)) = expansion_of(t) {
            if seen.insert(k) {
                abbrevs.push((k, exp));
            }
            for e in exp {
                set.insert((*e).to_string());
            }
        }
    }
    (set, abbrevs)
}

/// The domain of an email-shaped label. Infrastructure, not identity:
/// `mario.rossi@acme.example` is the person mario+rossi; the domain says
/// where the mailbox lives, and every mailbox at one company would
/// otherwise share its tokens. A heuristic: requires a dot after the '@'.
fn email_domain(label: &str) -> Option<String> {
    let at = label.find('@')?;
    let domain = &label[at + 1..];
    if domain.is_empty() || !domain.contains('.') {
        return None;
    }
    Some(domain.to_lowercase())
}

/// Count leading ASCII alphabetic bytes from `s` starting at byte index `i`.
fn count_ascii_alpha(s: &str, i: usize) -> usize {
    s.as_bytes()[i..]
        .iter()
        .take_while(|b| b.is_ascii_alphabetic())
        .count()
}

/// If `s[i..]` starts a dotted abbreviation sequence, return its exclusive end
/// byte index and the collapsed token with dots removed.
///
/// A dotted abbreviation sequence is a run of >=2 dot-separated alphabetic
/// segments where every segment is 1-3 ASCII alphabetic characters and the run
/// contains at least one dot; the run may end with a trailing dot. The
/// concatenation of its segments (dots removed) is the collapsed token, e.g.
/// `G.m.b.H.` -> `GmbH`, `m.b.h` -> `mbh`, `e.v` -> `ev`, `u.g` -> `ug`.
fn dotted_abbrev_at(s: &str, i: usize) -> Option<(usize, String)> {
    let bytes = s.as_bytes();
    let n1 = count_ascii_alpha(s, i);
    if !(1..=3).contains(&n1) {
        return None;
    }
    let mut pos = i + n1;
    let mut seg_count = 1usize;
    loop {
        if pos < bytes.len() && bytes[pos] == b'.' {
            if pos + 1 < bytes.len() && bytes[pos + 1].is_ascii_alphabetic() {
                let n = count_ascii_alpha(s, pos + 1);
                // A segment length outside 1-3 means the whole run is not a
                // collapsible dotted abbreviation, not just a truncated prefix.
                if !(1..=3).contains(&n) {
                    return None;
                }
                pos += 1 + n;
                seg_count += 1;
            } else {
                // Trailing dot: consume it only when the dot is not followed by
                // an alphabetic segment start.
                pos += 1;
                break;
            }
        } else {
            break;
        }
    }
    if seg_count < 2 {
        return None;
    }
    let collapsed: String = s[i..pos].chars().filter(|&c| c != '.').collect();
    Some((pos, collapsed))
}

/// Collapse dotted abbreviation sequences into their compact token so they
/// survive tokenization and feed the existing abbreviation expansion.
///
/// General rule: a whitespace-delimited run of >=2 dot-separated segments where
/// every segment is 1-3 alphanumeric characters and the run contains at least
/// one dot collapses to the concatenation of its segments (dots removed). The
/// run may carry a trailing dot. Examples: `G.m.b.H.` -> `gmbh` (after
/// lowercasing), `m.b.h` -> `mbh`, `e.v` -> `ev`, `u.g` -> `ug`.
///
/// Segments must be purely alphabetic, so numeric dotted forms are never
/// collapsed: `3.5` (digit segments) and `v1.2.3` (`v1` is not purely
/// alphabetic) remain unchanged.
fn collapse_dotted_abbreviations(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() {
            if let Some((end, collapsed)) = dotted_abbrev_at(s, i) {
                let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
                let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
                if before_ok && after_ok {
                    out.push_str(&collapsed);
                    i = end;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().expect("valid utf-8 char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn tokens(label: &str) -> Vec<String> {
    let local = match email_domain(label) {
        Some(d) => &label[..label.len() - d.len() - 1],
        None => label,
    };
    collapse_dotted_abbreviations(local)
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 3 && !STOPWORDS.contains(t))
        .map(|t| t.to_string())
        .collect()
}

/// Generate duplicate candidates. Blocking: entities sharing at least one
/// label token of length >= 3. Scoring: token Jaccard, a same-kind bonus,
/// a different-kind penalty. Pairs already connected by an edge in the
/// world are excluded — those are relationships, not duplicate claims.
/// Output is deterministic: score desc, then (a, b) asc.
pub fn candidates_report(snap: &Snapshot, min_score: f32) -> ErReport {
    let mut related: std::collections::BTreeSet<(String, String)> = Default::default();
    for e in &snap.edges {
        related.insert((e.source.0.clone(), e.target.0.clone()));
        related.insert((e.target.0.clone(), e.source.0.clone()));
    }
    // block: token -> entity ids
    let mut blocks: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    let mut dirs_excluded = 0usize;
    // (kind, tokens, email domain, had stopwords filtered)
    type Meta = (String, Vec<String>, Option<String>, bool);
    let mut labels: std::collections::BTreeMap<String, Meta> = Default::default();
    for (id, ent) in &snap.entities {
        if ent.kind == "dir" {
            dirs_excluded += 1;
            continue;
        }
        let lower = ent.label.to_lowercase();
        let had_stopwords = lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|t| t.len() >= 3 && STOPWORDS.contains(&t));
        let domain = email_domain(&ent.label);
        let ts = tokens(&ent.label);
        labels.insert(
            id.clone(),
            (ent.kind.clone(), ts.clone(), domain, had_stopwords),
        );
        for t in &ts {
            blocks.entry(t.clone()).or_default().push(id.clone());
        }
    }
    let mut pair_scores: std::collections::BTreeMap<(String, String), (f32, Vec<String>)> =
        Default::default();
    let mut skipped_blocks = 0usize;
    let mut largest_skipped_block = 0usize;
    for ids in blocks.values() {
        // a label containing the same token twice must not pair an entity
        // with itself — dedup within the block before pairing.
        let mut ids = ids.clone();
        ids.sort();
        ids.dedup();
        if ids.len() > MAX_BLOCK {
            skipped_blocks += 1;
            largest_skipped_block = largest_skipped_block.max(ids.len());
            continue;
        }
        for i in 0..ids.len() {
            for j in (i + 1)..ids.len() {
                if ids[i] == ids[j] {
                    continue;
                }
                let (a, b) = if ids[i] < ids[j] {
                    (ids[i].clone(), ids[j].clone())
                } else {
                    (ids[j].clone(), ids[i].clone())
                };
                if related.contains(&(a.clone(), b.clone())) {
                    continue;
                }
                let (ka, ta, da, swa) = &labels[&a];
                let (kb, tb, db, swb) = &labels[&b];
                let sa: std::collections::BTreeSet<String> = ta.iter().cloned().collect();
                let sb: std::collections::BTreeSet<String> = tb.iter().cloned().collect();
                let raw_inter: Vec<String> = sa.intersection(&sb).cloned().collect();
                if raw_inter.is_empty() {
                    continue;
                }
                let raw_union_len = sa.union(&sb).count();
                let raw_jaccard = raw_inter.len() as f32 / raw_union_len as f32;

                let (ea, abbrevs_a) = expanded_set(ta, tb);
                let (eb, abbrevs_b) = expanded_set(tb, ta);
                let exp_inter: Vec<String> = ea.intersection(&eb).cloned().collect();
                let exp_union_len = ea.union(&eb).count();
                let exp_jaccard = if exp_union_len == 0 {
                    0.0
                } else {
                    exp_inter.len() as f32 / exp_union_len as f32
                };

                let use_expanded = exp_jaccard > raw_jaccard;
                let (jaccard, shared_tokens): (f32, Vec<String>) = if use_expanded {
                    (exp_jaccard, exp_inter)
                } else {
                    (raw_jaccard, raw_inter)
                };

                let mut score = jaccard;
                let mut reasons = Vec::new();
                if use_expanded {
                    let mut seen: std::collections::BTreeSet<&'static str> = Default::default();
                    let mut expanded_reasons = 0usize;
                    for (abbr, exp) in abbrevs_a.iter().chain(abbrevs_b.iter()) {
                        if seen.insert(*abbr) {
                            reasons.push(format!(
                                "expanded: {} ~= {} (heuristic abbreviation expansion)",
                                abbr,
                                exp.join(" ")
                            ));
                            expanded_reasons += 1;
                        }
                    }
                    if expanded_reasons == 0 {
                        reasons.push("score path: expanded tokens".to_string());
                    }
                } else {
                    reasons.push("score path: raw tokens".to_string());
                }
                reasons.push(format!("shares tokens: {}", shared_tokens.join(", ")));
                if ka == kb {
                    score += 0.2;
                    reasons.push(format!("same kind: {ka}"));
                } else {
                    score -= 0.3;
                    reasons.push(format!("different kind: {ka} vs {kb}"));
                }
                if let Some(d) = da.clone().or_else(|| db.clone()) {
                    reasons.push(format!("email domain excluded from tokens: {d}"));
                }
                if *swa || *swb {
                    reasons.push("stopwords filtered before matching".to_string());
                }
                let entry = pair_scores.entry((a, b)).or_insert((f32::MIN, vec![]));
                if score > entry.0 {
                    *entry = (score, reasons);
                }
            }
        }
    }
    let mut out: Vec<CandidatePair> = pair_scores
        .into_iter()
        .filter(|(_, (s, _))| *s >= min_score)
        .map(|((a, b), (score, reasons))| CandidatePair {
            a,
            b,
            score,
            reasons,
        })
        .collect();
    out.sort_by(|x, y| {
        y.score
            .partial_cmp(&x.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| x.a.cmp(&y.a))
            .then_with(|| x.b.cmp(&y.b))
    });
    ErReport {
        pairs: out,
        skipped_blocks,
        largest_skipped_block,
        dirs_excluded,
    }
}

/// Pairs-only convenience over `candidates_report`; skips are invisible
/// here — prefer the report at any surface a human reads.
pub fn candidates(snap: &Snapshot, min_score: f32) -> Vec<CandidatePair> {
    candidates_report(snap, min_score).pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Entity;
    use physis_kernel::EntityId;

    fn snap(entities: &[(&str, &str, &str)], edges: &[(usize, usize)]) -> Snapshot {
        let mut s = Snapshot::default();
        for (i, (id, kind, label)) in entities.iter().enumerate() {
            s.entities.insert(
                id.to_string(),
                Entity {
                    id: EntityId(id.to_string()),
                    kind: kind.to_string(),
                    label: label.to_string(),
                    evidence: vec![i as u64],
                },
            );
        }
        for (a, b) in edges {
            s.edges.push(physis_kernel::Relation {
                source: EntityId(entities[*a].0.into()),
                predicate: physis_kernel::RelationType::DependsOn,
                target: EntityId(entities[*b].0.into()),
                confidence: 0.9,
                provenance: vec![1],
                derivation: None,
                temporal: physis_kernel::TemporalValidity::permanent(),
            });
        }
        s
    }

    #[test]
    fn identical_labels_on_different_ids_are_the_top_candidate() {
        let s = snap(
            &[
                ("file:a1", "file", "invoice parser"),
                ("file:a2", "file", "invoice parser"),
            ],
            &[],
        );
        let c = candidates(&s, 0.0);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].score, 1.2, "jaccard 1.0 + same-kind 0.2");
        assert!(c[0].reasons.iter().any(|r| r.contains("invoice")));
    }

    #[test]
    fn different_kinds_are_penalised_and_labelled() {
        let s = snap(
            &[
                ("file:a1", "file", "invoice parser"),
                ("person:b1", "person", "invoice parser"),
            ],
            &[],
        );
        let c = candidates(&s, 0.0);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].score, 0.7, "jaccard 1.0 - different-kind 0.3");
        assert!(c[0].reasons.iter().any(|r| r.contains("different kind")));
    }

    #[test]
    fn disjoint_labels_produce_no_candidates() {
        let s = snap(
            &[
                ("file:a1", "file", "alpha beta gamma"),
                ("file:b1", "file", "delta epsilon zeta"),
            ],
            &[],
        );
        assert!(candidates(&s, 0.0).is_empty());
    }

    #[test]
    fn pairs_already_related_are_excluded_not_scored() {
        let s = snap(
            &[
                ("file:a1", "file", "invoice parser"),
                ("file:a2", "file", "invoice parser"),
            ],
            &[(0, 1)],
        );
        assert!(
            candidates(&s, 0.0).is_empty(),
            "a relationship is not a duplicate claim"
        );
    }

    #[test]
    fn min_score_filters_and_order_is_deterministic() {
        let s = snap(
            &[
                ("file:a1", "file", "invoice parser"),
                ("file:a2", "file", "invoice parser"),
                ("file:a3", "file", "invoice parser pro"),
            ],
            &[],
        );
        let all = candidates(&s, 0.0);
        assert!(all.len() >= 2);
        for w in all.windows(2) {
            assert!(w[0].score >= w[1].score, "score desc");
        }
        let high = candidates(&s, 1.0);
        assert!(high.iter().all(|p| p.score >= 1.0));
    }

    #[test]
    fn short_tokens_do_not_block() {
        let s = snap(
            &[
                ("file:a1", "file", "ab cd ef"),
                ("file:b1", "file", "ab cd gh"),
            ],
            &[],
        );
        assert!(
            candidates(&s, 0.0).is_empty(),
            "tokens < 3 chars never block"
        );
    }
}

#[cfg(test)]
mod cap_tests {
    use super::*;
    use crate::engine::Entity;
    use physis_kernel::EntityId;

    fn snap_many(n: usize, shared: &str) -> Snapshot {
        let mut s = Snapshot::default();
        for i in 0..n {
            let id = format!("file:e{i}");
            s.entities.insert(
                id.clone(),
                Entity {
                    id: EntityId(id.clone()),
                    kind: "file".into(),
                    label: format!("{shared} doc{i}"),
                    evidence: vec![i as u64],
                },
            );
        }
        s
    }

    #[test]
    fn oversized_blocks_are_skipped_and_counted_not_silently_capped() {
        let s = snap_many(MAX_BLOCK + 5, "commonword");
        let r = candidates_report(&s, 0.0);
        assert_eq!(r.skipped_blocks, 1);
        assert_eq!(r.largest_skipped_block, MAX_BLOCK + 5);
        assert!(
            r.pairs.is_empty(),
            "the whole block is skipped, not truncated inside"
        );
    }

    #[test]
    fn blocks_at_the_limit_are_processed() {
        let s = snap_many(MAX_BLOCK, "commonword");
        let r = candidates_report(&s, 0.0);
        assert_eq!(r.skipped_blocks, 0);
        assert!(!r.pairs.is_empty());
    }

    #[test]
    fn candidates_wrapper_matches_the_report_pairs() {
        let s = snap_many(5, "commonword");
        assert_eq!(candidates(&s, 0.0), candidates_report(&s, 0.0).pairs);
    }
}

#[cfg(test)]
mod self_pair_tests {
    use super::*;
    use crate::engine::Entity;
    use physis_kernel::EntityId;

    #[test]
    fn a_label_repeating_a_token_never_pairs_an_entity_with_itself() {
        let mut s = Snapshot::default();
        s.entities.insert(
            "document:w.md::3".into(),
            Entity {
                id: EntityId("document:w.md::3".into()),
                kind: "document".into(),
                label: "the warehouse sync job between the database and the storefront".into(),
                evidence: vec![1],
            },
        );
        let r = candidates_report(&s, 0.0);
        assert!(r.pairs.is_empty(), "no self-pairs: got {:?}", r.pairs);
    }
}

#[cfg(test)]
mod normalization_tests {
    use super::*;
    use crate::engine::Entity;
    use physis_kernel::EntityId;

    fn ent(id: &str, kind: &str, label: &str) -> (String, Entity) {
        (
            id.to_string(),
            Entity {
                id: EntityId(id.into()),
                kind: kind.into(),
                label: label.into(),
                evidence: vec![1],
            },
        )
    }

    #[test]
    fn the_email_person_case_from_the_miss_list_clears_the_default_threshold() {
        // workout #2: Mario Rossi <-> mario.rossi@acme.example topped out
        // at 0.70 because the domain diluted the Jaccard. Normalized, the
        // local-part is the identity and the pair must clear 0.8.
        let mut s = Snapshot::default();
        let (k, v) = ent("file:crm", "file", "mario.rossi@acme.example");
        s.entities.insert(k, v);
        let (k, v) = ent("file:people", "file", "Mario Rossi");
        s.entities.insert(k, v);
        let r = candidates_report(&s, 0.0);
        assert_eq!(r.pairs.len(), 1);
        assert!(r.pairs[0].score >= 0.8, "score was {}", r.pairs[0].score);
        assert!(r.pairs[0]
            .reasons
            .iter()
            .any(|x| x.contains("email domain excluded from tokens: acme.example")));
    }

    #[test]
    fn a_prose_at_sign_without_a_domain_is_not_treated_as_email() {
        let mut s = Snapshot::default();
        let (k, v) = ent("file:a", "file", "meeting at 3@2.5 notes");
        s.entities.insert(k, v);
        let (k, v) = ent("file:b", "file", "meeting notes");
        s.entities.insert(k, v);
        // '2' and '5' are short; if the domain split were wrong the tokens
        // would include '5' or lose 'notes' — both entities keep 'meeting'
        // and 'notes', so the pair still forms.
        let r = candidates_report(&s, 0.0);
        assert_eq!(r.pairs.len(), 1);
    }

    #[test]
    fn stopword_only_shares_produce_no_candidates_but_are_stated() {
        let mut s = Snapshot::default();
        let (k, v) = ent("file:a", "file", "the warehouse sync");
        s.entities.insert(k, v);
        let (k, v) = ent("file:b", "file", "the storefront sync");
        s.entities.insert(k, v);
        // 'the' filtered -> share 'sync' still blocks, but a pair sharing
        // ONLY stopwords must not exist at all
        let (k, v) = ent("file:c", "file", "the warehouse");
        s.entities.insert(k, v);
        let (k, v) = ent("file:d", "file", "the storefront");
        s.entities.insert(k, v);
        let r = candidates_report(&s, 0.0);
        let junk: Vec<_> = r
            .pairs
            .iter()
            .filter(|p| p.reasons.iter().any(|x| x.contains("the")))
            .collect();
        assert!(junk.is_empty(), "stopword-only shares must not block");
    }

    #[test]
    fn dir_entities_are_excluded_and_counted() {
        let mut s = Snapshot::default();
        let (k, v) = ent("dir:a", "dir", "documents invoices");
        s.entities.insert(k, v);
        let (k, v) = ent("dir:b", "dir", "documents archive");
        s.entities.insert(k, v);
        let (k, v) = ent("file:a", "file", "documents invoices");
        s.entities.insert(k, v);
        let (k, v) = ent("file:b", "file", "documents archive");
        s.entities.insert(k, v);
        let r = candidates_report(&s, 0.0);
        assert_eq!(r.dirs_excluded, 2);
        assert!(
            r.pairs
                .iter()
                .all(|p| !p.a.starts_with("dir:") && !p.b.starts_with("dir:")),
            "dirs never appear in pairs"
        );
        // the two files still pair
        assert_eq!(r.pairs.len(), 1);
    }
}

#[cfg(test)]
mod abbreviation_tests {
    use super::*;
    use crate::engine::Entity;
    use physis_kernel::EntityId;

    fn snap(entities: &[(&str, &str, &str)]) -> Snapshot {
        let mut s = Snapshot::default();
        for (i, (id, kind, label)) in entities.iter().enumerate() {
            s.entities.insert(
                id.to_string(),
                Entity {
                    id: EntityId(id.to_string()),
                    kind: kind.to_string(),
                    label: label.to_string(),
                    evidence: vec![i as u64],
                },
            );
        }
        s
    }

    #[test]
    fn abbreviated_and_expanded_legal_form_surface_above_threshold() {
        let s = snap(&[
            ("file:a", "file", "Acme GmbH"),
            (
                "file:b",
                "file",
                "Acme Gesellschaft mit beschraenkter Haftung",
            ),
        ]);
        let r = candidates_report(&s, 0.0);
        assert_eq!(r.pairs.len(), 1);
        assert!(
            r.pairs[0].score > 0.8,
            "expected > 0.8, got {} reasons={:?}",
            r.pairs[0].score,
            r.pairs[0].reasons
        );
        assert!(
            r.pairs[0]
                .reasons
                .iter()
                .any(|r| r.contains("expanded: gmbh ~= gesellschaft beschraenkter haftung (heuristic abbreviation expansion)")),
            "missing expansion reason: {:?}",
            r.pairs[0].reasons
        );
    }

    #[test]
    fn shared_abbreviation_tokens_alone_do_not_reach_threshold() {
        // "Beta GmbH"  -> raw tokens {acme? no} {beta, gmbh}
        // "Acme GmbH"  -> raw tokens {acme, gmbh}
        // Raw: intersection {gmbh}=1, union {acme,beta,gmbh}=3 => Jaccard 1/3 ~= 0.333...
        // "gmbh" appears on both sides, so expansion is not applied to the shared
        // abbreviation (it bridges abbreviation-to-long-form, not shared abbrev tokens).
        // Expanded sets equal raw sets => expanded Jaccard == raw Jaccard; raw path wins.
        // Score = Jaccard + same-kind = 1/3 + 0.2 ~= 0.533..., which stays below 0.8.
        let s = snap(&[
            ("file:a", "file", "Beta GmbH"),
            ("file:b", "file", "Acme GmbH"),
        ]);
        let r = candidates_report(&s, 0.0);
        assert_eq!(r.pairs.len(), 1);
        assert!(
            r.pairs[0].score < 0.8,
            "expected < 0.8, got {} reasons={:?}",
            r.pairs[0].score,
            r.pairs[0].reasons
        );
    }

    #[test]
    fn raw_token_match_reports_no_expansion_reason() {
        let s = snap(&[
            ("file:a1", "file", "invoice parser"),
            ("file:a2", "file", "invoice parser"),
        ]);
        let r = candidates_report(&s, 0.0);
        assert_eq!(r.pairs.len(), 1);
        assert!(
            r.pairs[0].reasons.iter().all(
                |r| !r.contains("expanded:") && !r.contains("heuristic abbreviation expansion")
            ),
            "raw-only match must not carry expansion reason: {:?}",
            r.pairs[0].reasons
        );
        assert!(
            r.pairs[0]
                .reasons
                .iter()
                .any(|r| r == "score path: raw tokens"),
            "expected raw path reason: {:?}",
            r.pairs[0].reasons
        );
    }
}

#[cfg(test)]
mod dotted_abbreviation_tests {
    use super::*;

    #[test]
    fn tokens_collapse_dotted_legal_form() {
        let ts = tokens("Acme G.m.b.H. supplier file");
        assert!(
            ts.contains(&"gmbh".to_string()),
            "expected collapsed gmbh token, got {ts:?}"
        );
        assert!(
            !ts.iter()
                .any(|t| t == "g" || t == "m" || t == "b" || t == "h"),
            "single-char dotted segments must not survive tokenization: {ts:?}"
        );
    }

    #[test]
    fn dotted_abbreviation_surfaces_against_long_form_with_expansion_reason() {
        let mut s = Snapshot::default();
        s.entities.insert(
            "file:a".into(),
            crate::engine::Entity {
                id: physis_kernel::EntityId("file:a".into()),
                kind: "file".into(),
                label: "Acme G.m.b.H. supplier file".into(),
                evidence: vec![1],
            },
        );
        s.entities.insert(
            "file:b".into(),
            crate::engine::Entity {
                id: physis_kernel::EntityId("file:b".into()),
                kind: "file".into(),
                label: "Acme Gesellschaft mit beschraenkter Haftung supplier file".into(),
                evidence: vec![2],
            },
        );
        let r = candidates_report(&s, 0.0);
        assert_eq!(r.pairs.len(), 1);
        assert!(
            r.pairs[0].score > 0.8,
            "expected > 0.8, got {} reasons={:?}",
            r.pairs[0].score,
            r.pairs[0].reasons
        );
        assert!(
            r.pairs[0]
                .reasons
                .iter()
                .any(|r| r.contains("expanded: gmbh")),
            "missing expansion reason naming gmbh: {:?}",
            r.pairs[0].reasons
        );
    }

    #[test]
    fn numeric_dotted_forms_are_not_collapsed() {
        assert_eq!(tokens("3.5"), Vec::<String>::new());
        assert_eq!(tokens("v1.2.3"), tokens("v1 2 3"));
    }
}
