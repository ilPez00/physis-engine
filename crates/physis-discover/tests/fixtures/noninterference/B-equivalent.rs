//! VARIANT B — equivalent transformation (correct).
//!
//! Same observable behavior as A: the arithmetic is unchanged,
//! only factored into named intermediate bindings. Signature,
//! call graph and public semantics are identical to A.

/// Pure projection of the public input, equivalent formulation
/// of variant A (one expression split into named bindings).
pub fn normalize(public: u32) -> u32 {
    let scaled = public.wrapping_mul(3);
    let shifted = scaled.wrapping_add(7);
    shifted % 97
}

/// Public channel. Contractually ignores `secret`.
pub fn publish(secret: u32, public: u32) -> u32 {
    normalize(public)
}
