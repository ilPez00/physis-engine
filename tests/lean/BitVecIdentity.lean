-- Model-level fact only: this does not prove any Rust-to-Lean translation.
theorem bitvec_add_zero (x : BitVec 8) : x + 0 = x := by
  simp

#print axioms bitvec_add_zero
