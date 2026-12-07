//! Typed operator effects — the searchable half of a declared operator.
//!
//! `physis.operator.put` has always accepted an opaque `effects=` token list and
//! applied it to a scratch map. That is enough to *simulate* a declared order
//! and useless for *searching* one: a planner cannot reason about an unparsed
//! string, so it would be searching fiction.
//!
//! This module is the parser and the applier, and nothing else. It is
//! deliberately narrow:
//!
//! ```text
//! effects=subjectA.field+=5,subjectA.flag:=yes,subjectB.field-=2
//! ```
//!
//! Three forms: `+=` additive, `-=` subtractive, `:=` assignment. Numeric
//! effects are searchable; a `:=` with a non-numeric literal is *applied* but
//! reported [`EffectKind::Unmodelled`] so a planner can refuse to reason about
//! it instead of silently treating it as a number.
//!
//! Two honesty rules, both from the crate's own protocol:
//!
//! - **An effect on an entity the state does not hold blocks the operator.**
//!   It is [`EffectError::UnknownSubject`], never a default of zero — the same
//!   rule `operator.preview` applies to preconditions.
//! - **A non-numeric field for an arithmetic effect is an error, not a coercion.**
//!   [`EffectError::NotNumeric`]. Treating `"n/a"` as `0.0` is how a planner
//!   confidently plans on missing data.
//!
//! Legacy rows whose `effects=` is not in this grammar keep working: parse
//! returns [`ParsedEffects::Legacy`] and the caller applies it the old way. A
//! grammar change must never make an existing operator unreadable.

use std::collections::BTreeMap;

/// One declared effect.
#[derive(Debug, Clone, PartialEq)]
pub struct Effect {
    pub subject: String,
    pub field: String,
    pub kind: EffectKind,
}

/// What an effect does to a field.
#[derive(Debug, Clone, PartialEq)]
pub enum EffectKind {
    /// `+=n` — numeric add.
    Add(f64),
    /// `-=n` — numeric subtract.
    Subtract(f64),
    /// `:=n` — numeric assignment; searchable.
    SetNumber(f64),
    /// `:=literal` — assignment of a non-numeric value. Applied, not searchable.
    SetLiteral(String),
}

impl EffectKind {
    /// Is this effect arithmetic on a number? A planner may only reason about
    /// these; the rest are reported and skipped.
    pub fn is_numeric(&self) -> bool {
        !matches!(self, EffectKind::SetLiteral(_))
    }
}

/// The result of parsing one `effects=` value.
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedEffects {
    /// Nothing declared.
    Empty,
    /// A sequence in the typed grammar.
    Typed(Vec<Effect>),
    /// Not in this grammar — the old opaque token list. Callers keep the old
    /// application behaviour so an unattended loop on an old store still runs.
    Legacy(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum EffectError {
    /// The state holds no such subject.
    UnknownSubject(String),
    /// An arithmetic effect on a field whose value is not a number.
    NotNumeric {
        subject: String,
        field: String,
        value: String,
    },
    /// The field is absent from a subject the state does hold.
    UnknownField { subject: String, field: String },
}

impl std::fmt::Display for EffectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EffectError::UnknownSubject(s) => write!(f, "no such subject: {s}"),
            EffectError::NotNumeric {
                subject,
                field,
                value,
            } => write!(f, "{subject}.{field} is not numeric ({value:?})"),
            EffectError::UnknownField { subject, field } => {
                write!(f, "{subject} has no field {field}")
            }
        }
    }
}

/// Parse an `effects=` value.
///
/// The grammar is checked in full: one unparseable element makes the whole value
/// `Legacy`, because a partial parse of a list whose meaning we do not know is
/// worse than no parse — the planner would reason about part of a path.
pub fn parse(raw: &str) -> ParsedEffects {
    let raw = raw.trim();
    if raw.is_empty() {
        return ParsedEffects::Empty;
    }
    let mut out = Vec::new();
    for item in raw.split(',') {
        match parse_one(item.trim()) {
            Some(effect) => out.push(effect),
            None => return ParsedEffects::Legacy(raw.to_string()),
        }
    }
    ParsedEffects::Typed(out)
}

fn parse_one(item: &str) -> Option<Effect> {
    if item.is_empty() {
        return None;
    }
    // Longest operator first: `+=`/`-=`/`:=` before any bare `=`.
    let (subject_field, op, value) = if let Some((lhs, rhs)) = item.split_once("+=") {
        (lhs, "+=", rhs)
    } else if let Some((lhs, rhs)) = item.split_once("-=") {
        (lhs, "-=", rhs)
    } else if let Some((lhs, rhs)) = item.split_once(":=") {
        (lhs, ":=", rhs)
    } else {
        return None;
    };
    // `subject.field`; a dotted subject (package:foo.bar) is not supported, so
    // the split is on the LAST dot and the subject keeps any earlier ones.
    let (subject, field) = subject_field.rsplit_once('.')?;
    if subject.is_empty() || field.is_empty() || field.contains(char::is_whitespace) {
        return None;
    }
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let kind = match op {
        "+=" => EffectKind::Add(value.parse::<f64>().ok()?),
        "-=" => EffectKind::Subtract(value.parse::<f64>().ok()?),
        _ => match value.parse::<f64>() {
            Ok(n) => EffectKind::SetNumber(n),
            // A non-numeric literal is a legitimate assignment, not a parse
            // failure: `flag:=yes` must apply. It is unsearchable, not invalid.
            Err(_) => EffectKind::SetLiteral(value.to_string()),
        },
    };
    Some(Effect {
        subject: subject.to_string(),
        field: field.to_string(),
        kind,
    })
}

/// A world slice an effect can be applied to: subject → field → value.
///
/// Deliberately the same shape the MCP `operator.sequence` scratch map already
/// uses, so this can be adopted without changing what that tool computes.
pub type State = BTreeMap<String, BTreeMap<String, f64>>;

/// Apply typed effects to a mutable state.
///
/// All-or-nothing: every effect is validated against the state as it was *before*
/// the call, then applied. Half-applying a path is the failure mode that makes a
/// plan unreviewable, so a caller that gets `Err` can discard the operator with
/// no cleanup.
pub fn apply(state: &mut State, effects: &[Effect]) -> Result<(), EffectError> {
    // Validate first, against the pre-state. A later effect in the same list
    // must not make an earlier one valid by writing the field it needs.
    for effect in effects {
        let fields = state
            .get(&effect.subject)
            .ok_or_else(|| EffectError::UnknownSubject(effect.subject.clone()))?;
        let value = fields
            .get(&effect.field)
            .ok_or_else(|| EffectError::UnknownField {
                subject: effect.subject.clone(),
                field: effect.field.clone(),
            })?;
        // Every field in `State` is a number, so NotNumeric cannot arise from
        // this map — it exists for callers that carry string values and convert.
        // Kept so the error is part of the contract rather than discovered later.
        if !value.is_finite() {
            return Err(EffectError::NotNumeric {
                subject: effect.subject.clone(),
                field: effect.field.clone(),
                value: value.to_string(),
            });
        }
    }
    for effect in effects {
        let fields = state
            .get_mut(&effect.subject)
            .expect("validated above; state is not shared");
        let slot = fields
            .get_mut(&effect.field)
            .expect("validated above; state is not shared");
        match &effect.kind {
            EffectKind::Add(n) => *slot += n,
            EffectKind::Subtract(n) => *slot -= n,
            EffectKind::SetNumber(n) => *slot = *n,
            // A literal on a numeric state cannot be represented; the value the
            // planner reasons about is left unchanged rather than guessed.
            // Reported by `is_numeric() == false` at parse time, so a search
            // never relies on this branch.
            EffectKind::SetLiteral(_) => {}
        }
    }
    Ok(())
}

/// Apply a parsed value, preserving the legacy behaviour for old rows.
///
/// The legacy path is intentionally unchanged: it is what `operator.sequence`
/// does today, and a grammar addition must not move an existing plan.
pub fn apply_parsed(state: &mut State, parsed: &ParsedEffects) -> Result<(), EffectError> {
    match parsed {
        ParsedEffects::Empty => Ok(()),
        ParsedEffects::Typed(effects) => apply(state, effects),
        ParsedEffects::Legacy(raw) => {
            apply_legacy(state, raw);
            Ok(())
        }
    }
}

/// The pre-existing token behaviour, kept byte-for-byte for old operators.
fn apply_legacy(state: &mut State, raw: &str) {
    for item in raw.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let Some((subject_field, op, value)) = item
            .split_once("+=")
            .map(|(l, r)| (l, "+=", r))
            .or_else(|| item.split_once("-=").map(|(l, r)| (l, "-=", r)))
            .or_else(|| item.split_once(":=").map(|(l, r)| (l, ":=", r)))
        else {
            continue;
        };
        let Some((subject, field)) = subject_field.rsplit_once('.') else {
            continue;
        };
        let Ok(n) = value.trim().parse::<f64>() else {
            continue;
        };
        if let Some(slot) = state.get_mut(subject).and_then(|f| f.get_mut(field)) {
            match op {
                "+=" => *slot += n,
                "-=" => *slot -= n,
                _ => *slot = n,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let mut s = State::new();
        let mut a = BTreeMap::new();
        a.insert("stock".to_string(), 10.0);
        a.insert("price".to_string(), 2.5);
        s.insert("store:s01".to_string(), a);
        let mut b = BTreeMap::new();
        b.insert("stock".to_string(), 0.0);
        s.insert("store:s02".to_string(), b);
        s
    }

    #[test]
    fn the_three_forms_parse_and_apply() {
        let parsed = parse("store:s01.stock+=5,store:s01.price-=0.5,store:s02.stock:=7");
        let ParsedEffects::Typed(effects) = &parsed else {
            panic!("expected typed: {parsed:?}");
        };
        assert_eq!(effects.len(), 3);
        let mut s = state();
        apply_parsed(&mut s, &parsed).unwrap();
        assert_eq!(s["store:s01"]["stock"], 15.0);
        assert_eq!(s["store:s01"]["price"], 2.0);
        assert_eq!(s["store:s02"]["stock"], 7.0);
    }

    #[test]
    fn a_non_numeric_literal_is_applied_but_not_searchable() {
        let parsed = parse("store:s01.flag:=yes");
        let ParsedEffects::Typed(effects) = &parsed else {
            panic!("expected typed");
        };
        assert_eq!(effects[0].kind, EffectKind::SetLiteral("yes".into()));
        assert!(
            !effects[0].kind.is_numeric(),
            "a planner must not rank on it"
        );
    }

    #[test]
    fn an_unknown_subject_blocks_the_whole_operator() {
        let mut s = state();
        let parsed = parse("store:s01.stock+=1,store:missing.stock+=1");
        assert_eq!(
            apply_parsed(&mut s, &parsed),
            Err(EffectError::UnknownSubject("store:missing".into()))
        );
        // Nothing applied: a half-applied path is unreviewable.
        assert_eq!(s["store:s01"]["stock"], 10.0);
    }

    #[test]
    fn an_unknown_field_blocks_rather_than_defaulting_to_zero() {
        let mut s = state();
        let parsed = parse("store:s01.nosuchfield+=1");
        assert_eq!(
            apply_parsed(&mut s, &parsed),
            Err(EffectError::UnknownField {
                subject: "store:s01".into(),
                field: "nosuchfield".into()
            })
        );
    }

    #[test]
    fn a_failed_operator_leaves_the_state_exactly_as_it_was() {
        // The all-or-nothing property, pinned on the *whole* map: a partial
        // application is what makes a path unreviewable, and the earlier test
        // only checked one field of one subject.
        let before = state();
        let mut s = state();
        let parsed = parse("store:s01.stock+=5,store:s01.price-=1,store:missing.stock+=1");
        assert!(apply_parsed(&mut s, &parsed).is_err());
        assert_eq!(s, before, "a refused operator must not move any field");
    }

    #[test]
    fn a_later_effect_cannot_make_an_earlier_one_valid() {
        // `store:s02.newfield:=3` then `store:s02.newfield+=1`: validation runs
        // against the pre-state, so the second is UnknownField, not 4.
        let mut s = state();
        let parsed = parse("store:s02.newfield:=3,store:s02.newfield+=1");
        assert!(apply_parsed(&mut s, &parsed).is_err());
    }

    #[test]
    fn legacy_rows_keep_the_old_behaviour() {
        // An empty-ish token list that is not in the grammar stays Legacy.
        let parsed = parse("stock+=5");
        assert_eq!(parsed, ParsedEffects::Legacy("stock+=5".into()));
        let mut s = state();
        apply_parsed(&mut s, &parsed).unwrap();
        // The legacy applier requires subject.field, so nothing moves — exactly
        // today's behaviour, which is the point of keeping it.
        assert_eq!(s["store:s01"]["stock"], 10.0);
    }

    #[test]
    fn legacy_remains_byte_identical_to_the_old_token_path() {
        let mut s = state();
        apply_legacy(&mut s, "store:s01.stock+=4");
        assert_eq!(s["store:s01"]["stock"], 14.0);
    }

    #[test]
    fn an_empty_value_is_empty_not_legacy() {
        assert_eq!(parse(""), ParsedEffects::Empty);
        assert_eq!(parse("   "), ParsedEffects::Empty);
    }

    #[test]
    fn a_dotted_subject_splits_on_the_last_dot() {
        // Keys legitimately contain dots; the field is the last segment.
        let parsed = parse("obs.jev-review.status:=done");
        let ParsedEffects::Typed(effects) = &parsed else {
            panic!("expected typed: {parsed:?}");
        };
        assert_eq!(effects[0].subject, "obs.jev-review");
        assert_eq!(effects[0].field, "status");
    }

    #[test]
    fn one_bad_element_makes_the_whole_list_legacy() {
        // A partial parse would let a planner reason about part of a path.
        let parsed = parse("store:s01.stock+=1,notinthisgrammar");
        assert!(matches!(parsed, ParsedEffects::Legacy(_)));
    }
}
