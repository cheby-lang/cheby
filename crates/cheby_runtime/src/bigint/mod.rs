//! `std::bigint` kernels (D-2103, D-2111): integers of any size.
//!
//! - [`limbs`]: magnitudes as little-endian 64-bit limbs, and the
//!   algorithms on them.
//! - `kernels`: signed values, the canonical bytes of a `Big` (D-2104), and
//!   the C entry points of `std/bigint.cheby`.
//!
//! Equality, hashing and debug text are `std::bigint`'s own hooks, in
//! Cheby (D-2109): the canonical form makes the built-in ones of its parts
//! agree with the numbers.

mod kernels;
mod limbs;

#[cfg(test)]
mod tests;

/// Appends every `std::bigint` kernel symbol and its address to `out`.
pub(crate) fn kernels(out: &mut Vec<(&'static str, *const u8)>) {
    out.extend(kernels::all().iter().map(|kernel| (kernel.0, kernel.1)));
}

/// The std modules whose every kernel is registered here.
pub(crate) const COMPLETE: &[&str] = &["bigint"];

/// The C signatures of the kernels, as the Rust types they take and
/// return, for the cross-check against `std/bigint.cheby` in `symbols.rs`.
#[cfg(test)]
pub(crate) fn signatures() -> Vec<(&'static str, &'static [&'static str], &'static str)> {
    kernels::all()
        .iter()
        .map(|kernel| (kernel.0, kernel.2, kernel.3))
        .collect()
}
