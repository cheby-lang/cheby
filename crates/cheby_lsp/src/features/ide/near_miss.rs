//! The near-miss list of "Satisfy interface…" (D-1696, X §6.6, F §7):
//! the interfaces a type misses by one function.
//!
//! A view over [`compute`], the computation hover and the lenses read
//! (G2-Q2, D-2150): its `Missing` near misses, each an interface of which
//! exactly one function has no function of its name in the type's module
//! while another has, and every function there by name can count for the
//! type: none names another type of the module where the interface
//! function has `Self` (D-045), and none is a key or call-site function
//! (D-2169). The candidates are every
//! interface the type's module sees, the session's own, its
//! dependencies', std's and the prelude's; satisfaction is structural, so
//! the module need not import the interface. An empty interface is never
//! a near miss (D-166).

use cheby_driver::analysis::{DefId, DefIndex, ModuleView, Snapshot};

use super::satisfaction::{NearKind, compute};

/// One interface that a type misses by one function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NearMiss {
    /// The interface.
    pub interface: DefId,
    /// The one function of the interface that the type's module lacks.
    pub function: DefId,
}

/// The near misses of the type `ty` of `view`, a module of `snapshot`, in
/// module and item order. Empty for a module that is not one of the
/// session's own (D-1700), such as the binary's std seen from a package, and
/// for an item that is no type. Unmemoized, as the action reads it once.
pub(crate) fn near_misses(
    snapshot: &Snapshot,
    view: ModuleView<'_>,
    ty: DefIndex,
) -> Vec<NearMiss> {
    if !view.is_own() {
        return Vec::new();
    }
    let Some(found) = compute(snapshot, view, view.id(), DefId::new(view.id(), ty)) else {
        return Vec::new();
    };
    found
        .near
        .into_iter()
        .filter_map(|near| match near.kind {
            NearKind::Missing { missing } => Some(NearMiss {
                interface: near.iface,
                function: missing,
            }),
            NearKind::LessVisible | NearKind::Signature | NearKind::Undetermined => None,
        })
        .collect()
}

#[cfg(test)]
#[path = "near_miss_tests.rs"]
mod tests;
