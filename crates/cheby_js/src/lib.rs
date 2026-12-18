//! The JavaScript backend (ADR-0048): the emitter makes a record of each MIR
//! unit, the link decides from all records which functions wait, bounce and
//! count handles, and writes files or one bundle.
//!
//! See `docs/plan/architecture.md`.

mod ast;
pub mod bundle;
mod emit;
pub mod foreign;
pub mod link;
mod names;
mod print;
pub mod record;
#[cfg(test)]
mod test_support;
pub mod types;
pub mod values;

pub use emit::{constant_name, emit, emit_evaluating, entry_name, initializer_name};
pub use names::package_dir;
