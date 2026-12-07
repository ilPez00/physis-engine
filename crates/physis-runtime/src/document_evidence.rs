//! Candidate contradictions between explicitly structured, already observed claims.
//! Citations and revisions are caller-provided; resolve them against the canonical world.
//! This module neither extracts claims from text nor verifies their truth or provenance.

const MAX_FIELD: usize = 1024;
const MAX_CLAIMS: usize = 64;
const MAX_RESULTS: usize = 64;
const MAX_SPAN: u64 = 65_536;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Citation {
    pub entity_id: String,
    pub source_revision: String,
    pub start_byte: u64,
    pub end_byte: u64,
    pub start_line: u64,
    pub end_line: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Value {
    Number { decimal: String, unit: String },
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub subject: String,
    pub predicate: String,
    pub context: String,
    pub value: Value,
    pub polarity: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fragment {
    pub citation: Citation,
    pub world_revision: String,
    pub claims: Vec<Claim>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    UnequalNumbers,
    OppositePolarity,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub left: Citation,
    pub right: Citation,
    pub left_claim: usize,
    pub right_claim: usize,
    pub reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comparison {
    pub candidates: Vec<Candidate>,
    pub truncated: bool,
}

fn field(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_FIELD
        && value.trim() == value
        && !value.eq_ignore_ascii_case("unknown")
        && !value.chars().any(char::is_control)
}

// Canonicalize bounded base-10 strings without floating point or integer overflow.
fn decimal(value: &str) -> Option<(bool, String, String)> {
    if value.len() > 128 || value.is_empty() {
        return None;
    }
    let (negative, digits) = match value.as_bytes()[0] {
        b'-' => (true, &value[1..]),
        b'+' => (false, &value[1..]),
        _ => (false, value),
    };
    let (integer, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if integer.is_empty()
        || !integer.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || (digits.contains('.') && fraction.is_empty())
    {
        return None;
    }
    let integer = integer.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    Some((
        negative && !(integer.is_empty() && fraction.is_empty()),
        integer.into(),
        fraction.into(),
    ))
}

fn validate(fragment: &Fragment) -> Result<(), &'static str> {
    let c = &fragment.citation;
    if !field(&c.entity_id)
        || !matches!(c.entity_id.split_once(':'), Some((kind, id)) if field(kind) && field(id))
        || !field(&c.source_revision)
        || !field(&fragment.world_revision)
        || c.start_byte >= c.end_byte
        || c.end_byte - c.start_byte > MAX_SPAN
        || c.start_line == 0
        || c.start_line > c.end_line
        || c.end_line - c.start_line > MAX_SPAN
        || fragment.claims.len() > MAX_CLAIMS
    {
        return Err("invalid fragment or citation");
    }
    for claim in &fragment.claims {
        if !field(&claim.subject) || !field(&claim.predicate) || !field(&claim.context) {
            return Err("invalid claim reference or context");
        }
        match &claim.value {
            Value::Text(text) if field(text) => (),
            Value::Number { decimal: n, unit } if field(unit) && decimal(n).is_some() => (),
            _ => return Err("invalid claim value"),
        }
    }
    Ok(())
}

/// Compare claims only within the same observed world and explicit context.
/// Empty results mean abstention, not agreement. Numeric candidates assume the
/// caller's predicate represents one value in that context; this is not verified.
pub fn compare(
    left: &Fragment,
    right: &Fragment,
    limit: usize,
) -> Result<Comparison, &'static str> {
    validate(left)?;
    validate(right)?;
    if limit == 0 || limit > MAX_RESULTS {
        return Err("invalid result limit");
    }
    let mut result = Comparison {
        candidates: Vec::new(),
        truncated: false,
    };
    if left.world_revision != right.world_revision
        || (left.citation.entity_id == right.citation.entity_id
            && left.citation.source_revision != right.citation.source_revision)
    {
        return Ok(result);
    }
    for (i, a) in left.claims.iter().enumerate() {
        for (j, b) in right.claims.iter().enumerate() {
            if a.subject != b.subject || a.predicate != b.predicate || a.context != b.context {
                continue;
            }
            let (equal, numeric) = match (&a.value, &b.value) {
                (Value::Text(x), Value::Text(y)) => (x == y, false),
                (
                    Value::Number {
                        decimal: x,
                        unit: u,
                    },
                    Value::Number {
                        decimal: y,
                        unit: v,
                    },
                ) if u == v => (decimal(x) == decimal(y), true),
                _ => continue,
            };
            let reason = if equal && a.polarity != b.polarity {
                Reason::OppositePolarity
            } else if numeric && !equal && a.polarity && b.polarity {
                Reason::UnequalNumbers
            } else {
                continue;
            };
            if result.candidates.len() == limit {
                result.truncated = true;
                return Ok(result);
            }
            result.candidates.push(Candidate {
                left: left.citation.clone(),
                right: right.citation.clone(),
                left_claim: i,
                right_claim: j,
                reason,
            });
        }
    }
    Ok(result)
}
