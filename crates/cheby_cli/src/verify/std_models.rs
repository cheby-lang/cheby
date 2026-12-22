//! The models of the standard library that the prover will understand
//! (D-2352): the functions of `std::list`, `std::map`, `std::set`,
//! `std::string`, `std::option` and `std::result` as definitions in the
//! solver's logic. They come with package F15 of M6, and until then every
//! std function is an unknown function of its arguments, or an unknown
//! value, that keeps its contract (D-2346, D-2349, D-2843).

use cheby_iface::DefId;

/// The model of the std function `def` as a term over `args`, or `None`
/// when there is none: always, until F15 (D-2843).
#[must_use]
pub(crate) fn model(_def: DefId, _args: &[String]) -> Option<String> {
    None
}
