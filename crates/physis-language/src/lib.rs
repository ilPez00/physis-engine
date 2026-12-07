//! Language perception above the kernel: no IO, model, execution, or second store.
//! Supported meaning is a controlled fragment, never arbitrary natural language.

// The README is the crate's documentation AND its test. Including it here
// turns every snippet into a doctest, so a snippet that names a variant
// that does not exist fails the build instead of shipping to crates.io.
// That is not hypothetical: physis-language 1.8.1 shipped a README naming
// `SourceLanguage::English`, and the variant is `En`. Nothing compiled the
// README, so nothing caught it.
#![doc = include_str!("../README.md")]

mod ir;
mod parse;
mod proof;
mod record;
pub mod relations;

pub use ir::*;
pub use parse::{inspect, linearize};
pub use proof::{compare, infer, verify_proof};
pub use record::LanguageRecord;

#[cfg(test)]
mod tests;
