//! VARIANT C — faulty mutation.
//!
//! Signature and call graph are unchanged: `publish` still CALLS
//! `normalize`. But the low bit of `secret` is XORed into the
//! result, so the public output now depends on `secret` and the
//! non-interference property is falsified by a concrete pair
//! (e.g. public=0, secret=0 vs secret=1).

/// Pure projection of the public input. No secret crosses in.
pub fn normalize(public: u32) -> u32 {
    public.wrapping_mul(3).wrapping_add(7) % 97
}

/// Public channel. MUTATED: `secret & 1` leaks into the result.
pub fn publish(secret: u32, public: u32) -> u32 {
    let base = normalize(public);
    base ^ (secret & 1)
}
