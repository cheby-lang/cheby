//! JavaScript emitter and link-time suspension analysis (ADR-0048).
//!
//! Planned for M4. See `docs/plan/architecture.md`.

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

pub use emit::{constant_name, emit, entry_name};
pub use names::package_dir;
