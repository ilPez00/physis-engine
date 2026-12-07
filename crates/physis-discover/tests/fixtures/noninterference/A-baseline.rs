//! VARIANT A — baseline (correct).
//!
//! `publish` contracts to ignore `secret`: the public output is
//! a pure function of `public` alone.

/// Pure projection of the public input. No secret crosses in.
pub fn normalize(public: u32) -> u32 {
    public.wrapping_mul(3).wrapping_add(7) % 97
}

/// Public channel. Contractually ignores `secret`.
pub fn publish(secret: u32, public: u32) -> u32 {
    normalize(public)
}
