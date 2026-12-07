//! Pure scoring math for the Tier-2 causal logit scorer (WO-4).
//!
//! Intentionally dependency-free — no candle, no tokenizers, no anyhow — so the
//! logprob-sum → softmax distribution math is unit-tested in the DEFAULT build
//! (feature off) with frozen inputs. This mirrors `embed.rs::softmax_candidates`
//! but is kept out of any feature gate so the decision-distribution contract is
//! always exercised.
//!
//! ## Normalization choice (documented)
//! Candidate log-probabilities are **summed** over the candidate's tokens
//! (teacher-forced log-softmax) and then **normalized by token count** — i.e. a
//! per-token average log-likelihood — before the cross-candidate softmax. Per-token
//! averaging keeps candidates of differing lengths comparable; WO-8 may revisit.
//! The softmax temperature comes from [`crate::CalibrationHead`] (default 1.0).

/// Numerically-stable softmax over `scores` scaled by `temperature`.
///
/// `scores` are the (optionally length-normalized) summed log-probabilities for
/// each candidate; this is the logprob-sum → probability projection. A
/// `temperature` of `1.0` is the neutral value (calibration overrides it).
/// Returns an empty vector when `scores` is empty so callers can rank directly.
///
/// `-inf` entries (a candidate that failed to score / had no tokens) collapse to
/// zero probability as long as at least one finite score exists; if every score
/// is non-finite the caller should abstain rather than call this.
pub fn softmax_scores(scores: &[f32], temperature: f32) -> Vec<f32> {
    if scores.is_empty() {
        return Vec::new();
    }
    let t = temperature.max(1e-6);
    let scale = 1.0f32 / t;
    // subtract the max for numerical stability; -inf stays -inf under the shift.
    let max = scores
        .iter()
        .copied()
        .reduce(f32::max)
        .unwrap_or(f32::NEG_INFINITY);
    // Non-finite (e.g. -inf for a candidate that failed to score) → 0 mass so it
    // never corrupts the distribution with NaN; finite scores are shifted by
    // `max` for numerical stability.
    let exps: Vec<f32> = scores
        .iter()
        .map(|&s| {
            if s.is_finite() {
                ((s - max) * scale).exp()
            } else {
                0.0
            }
        })
        .collect();
    let sum: f32 = exps.iter().copied().sum::<f32>().max(f32::MIN_POSITIVE);
    exps.iter().map(|e| e / sum).collect()
}

/// Length-normalize a summed log-probability into a per-token average
/// log-likelihood. Returns `-inf` when there are no tokens.
pub fn avg_logprob(sum_logprob: f32, n_tokens: usize) -> f32 {
    if n_tokens == 0 {
        f32::NEG_INFINITY
    } else {
        sum_logprob / n_tokens as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logprob_sum_to_softmax_is_a_valid_distribution() {
        // Frozen per-candidate log-prob SUMS (teacher-forced, per-token averaged).
        // A most likely (least negative), C middling, B worst.
        let scores = [-0.10f32, -0.80, -0.30];
        let probs = softmax_scores(&scores, 1.0);

        assert_eq!(probs.len(), scores.len());
        let total: f32 = probs.iter().sum();
        assert!(
            (total - 1.0).abs() < 1e-5,
            "distribution must sum to 1.0, got {total}"
        );
        assert!(
            probs.iter().all(|p| *p >= 0.0 && *p <= 1.0),
            "all probabilities must be in [0, 1]"
        );
        // Ranking is preserved by the log-prob sum.
        assert!(probs[0] > probs[2], "best must beat middle");
        assert!(probs[2] > probs[1], "middle must beat worst");
        // Confidence (cascade accept signal) equals the max probability.
        let conf = probs.iter().copied().fold(0.0f32, f32::max);
        assert!(
            (conf - probs[0]).abs() < 1e-9,
            "confidence must equal the max probability"
        );
    }

    #[test]
    fn softmax_scores_empty_is_empty() {
        assert!(softmax_scores(&[], 1.0).is_empty());
    }

    #[test]
    fn softmax_scores_temperature_sharpening() {
        // Wider gap so low temperature concentrates mass clearly above 0.99.
        let scores = [-0.1f32, -2.0];
        let sharp = softmax_scores(&scores, 0.1);
        let flat = softmax_scores(&scores, 5.0);
        assert!(
            sharp[0] > flat[0],
            "lower temperature must sharpen the distribution: {sharp:?} vs {flat:?}"
        );
        assert!(sharp[0] > 0.99, "sharpened best should dominate");
    }

    #[test]
    fn softmax_scores_handles_neg_inf_candidates() {
        // One candidate failed (-inf), the other finite. -inf must get ~0 prob,
        // the finite one ~1.0, no NaN.
        let scores = [f32::NEG_INFINITY, -0.2f32, -0.4f32];
        let probs = softmax_scores(&scores, 1.0);
        let total: f32 = probs.iter().sum();
        assert!((total - 1.0).abs() < 1e-5);
        assert!(probs[0].abs() < 1e-12, "-inf candidate must get ~0 prob");
        assert!(probs[1] > probs[2]);
        assert!(!probs.iter().any(|p| p.is_nan()), "no NaN allowed");
    }

    #[test]
    fn avg_logprob_normalizes_by_token_count() {
        // sum=-3.0 over 3 tokens → -1.0 per token.
        assert!((avg_logprob(-3.0, 3) - (-1.0)).abs() < 1e-6);
        // no tokens → -inf (caller should abstain).
        assert_eq!(avg_logprob(-2.0, 0), f32::NEG_INFINITY);
    }
}
