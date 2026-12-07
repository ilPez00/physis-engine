//! harmony — the music machine.
//!
//! Perceive pitches; reduce to **intervals** (the elaborable unit, not raw
//! notes), then to recurring **motifs** (repeated interval runs). Elaborate by
//! variation: transpose and invert.
//!
//! The interval representation is key-invariant, so the same shape is recognised
//! in any key. The noise is the interval that never repeats.

use std::collections::HashMap;

use physis_kernel::Observation;

use crate::{primitive, Coherence};

/// Consecutive pitch intervals (semitone deltas) — the key-invariant shape.
pub fn intervals(notes: &[i32]) -> Vec<i32> {
    notes.windows(2).map(|w| w[1] - w[0]).collect()
}

/// Recurring interval runs of length `len` appearing ≥ 2 times, most frequent
/// first (ties broken by the run itself, so the order is deterministic).
pub fn motifs(notes: &[i32], len: usize) -> Vec<(Vec<i32>, usize)> {
    let iv = intervals(notes);
    if len == 0 || iv.len() < len {
        return vec![];
    }
    let mut counts: HashMap<Vec<i32>, usize> = HashMap::new();
    for w in iv.windows(len) {
        *counts.entry(w.to_vec()).or_default() += 1;
    }
    let mut found: Vec<(Vec<i32>, usize)> = counts.into_iter().filter(|(_, c)| *c >= 2).collect();
    found.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    found
}

/// Shift every pitch (a variation in another key).
pub fn transpose(notes: &[i32], semitones: i32) -> Vec<i32> {
    notes.iter().map(|n| n + semitones).collect()
}

/// Mirror around the first pitch: every interval flips sign.
pub fn invert(notes: &[i32]) -> Vec<i32> {
    let Some(&pivot) = notes.first() else {
        return vec![];
    };
    let mut out = vec![pivot];
    for &n in &notes[1..] {
        out.push(pivot - (n - pivot));
    }
    out
}

/// One observation per motif.
pub fn observations(motifs: &[(Vec<i32>, usize)]) -> Vec<Observation> {
    motifs
        .iter()
        .map(|(m, count)| {
            // A motif that recurs is a shape; repetition is what makes it one.
            let coherence: Coherence = if *count >= 2 { 1 } else { -1 };
            primitive(
                "harmony",
                "motif",
                &m.iter().map(i32::to_string).collect::<Vec<_>>().join("_"),
                coherence,
                format!("motif {:?} ×{}", m, count),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_are_key_invariant() {
        assert_eq!(intervals(&[60, 62, 64]), vec![2, 2]);
        assert_eq!(intervals(&[67, 69, 71]), vec![2, 2]);
    }

    #[test]
    fn a_repeated_motif_is_found_and_a_unique_one_is_not() {
        let melody = vec![60, 62, 64, 63, 65, 67, 69, 68];
        let m = motifs(&melody, 3);
        assert!(
            m.iter().any(|(seq, c)| *seq == vec![2, 2, -1] && *c == 2),
            "motifs: {m:?}"
        );
        assert!(motifs(&melody, 7).is_empty(), "no 7-interval run repeats");
    }

    #[test]
    fn transposition_preserves_shape_and_inversion_mirrors_it() {
        assert_eq!(transpose(&[60, 64, 67], 5), vec![65, 69, 72]);
        assert_eq!(
            intervals(&transpose(&[60, 64, 67], 5)),
            intervals(&[60, 64, 67])
        );
        assert_eq!(invert(&[60, 64, 67]), vec![60, 56, 53]);
        assert_eq!(
            observations(&[((vec![2, 2, -1]), 2)])[0].get("coherence"),
            Some("1")
        );
    }
}
