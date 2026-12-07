//! Token discipline: floor of one, budget never exceeded, truncation
//! always reported.

use physis_query::{count_tokens, pack_sections};

#[test]
fn token_floor_is_one() {
    assert_eq!(count_tokens(""), 1);
    assert_eq!(count_tokens("x"), 1);
    assert!(count_tokens("Observation payload type changed") > 1);
}

#[test]
fn budget_is_never_exceeded_and_truncation_reported() {
    let sections = vec![
        ("OBJECT".into(), "X".into()),
        ("A".into(), "word ".repeat(500)),
        ("B".into(), "word ".repeat(500)),
    ];
    let (kept, truncated) = pack_sections(&sections, 100);
    assert!(truncated);
    let used: usize = kept
        .iter()
        .map(|(t, b)| count_tokens(t) + count_tokens(b))
        .sum();
    // First section (header) is always kept; the rest fit the budget.
    assert!(!kept.is_empty());
    assert_eq!(kept[0].0, "OBJECT");
    let rest: usize = kept
        .iter()
        .skip(1)
        .map(|(t, b)| count_tokens(t) + count_tokens(b))
        .sum();
    assert!(rest <= 100, "packed body exceeded budget: {rest}");
    let _ = used;
}

#[test]
fn context_packet_is_bounded() {
    // Covered end-to-end in integration::context; here the unit rule:
    let (kept, _) = pack_sections(&[("H".into(), "x".into())], 800);
    assert_eq!(kept.len(), 1);
}

/// Card L01: the packer's own rule, stated as a property rather than a
/// comment. `pack_sections` charges `title + body + 2` per section and always
/// keeps the first, so at budget 0 the first section is the only thing that can
/// survive — and the caller must be able to see that it did.
#[test]
fn packer_never_returns_more_than_the_budget_except_the_header() {
    let sections = vec![
        ("HEADER".into(), "x".into()),
        ("A".into(), "word ".repeat(50)),
    ];
    let (kept, truncated) = pack_sections(&sections, 0);
    assert!(truncated, "dropping a section must be reported");
    assert_eq!(kept.len(), 1, "at budget 0 only the header can survive");
    let spent: usize = kept
        .iter()
        .map(|(t, b)| count_tokens(t) + count_tokens(b) + 2)
        .sum();
    assert_eq!(spent, count_tokens("HEADER") + count_tokens("x") + 2);
}

/// The counter's floor of one is a property callers must not be surprised by:
/// an empty string costs 1, which is why the context compiler reports 0 for an
/// empty packet instead of letting a budget-0 compile look like an overflow.
#[test]
fn the_token_floor_of_one_is_visible_and_known() {
    assert_eq!(count_tokens(""), 1);
    assert_eq!(count_tokens("   "), 1);
    // Non-ASCII is counted in characters, so it cannot be cheaper per byte
    // than ASCII and cannot smuggle cost past a cap.
    let ascii = "a".repeat(100);
    let wide = "é".repeat(100);
    assert!(
        count_tokens(&wide) >= count_tokens(&ascii) / 2,
        "non-ASCII must not be free: {} vs {}",
        count_tokens(&wide),
        count_tokens(&ascii)
    );
}
