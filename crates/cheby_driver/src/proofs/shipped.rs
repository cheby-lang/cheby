//! Std's own `cheby.proofs` (D-2579, D-3042): the pairs of its types and its
//! interfaces, whose packages every build makes without their checks.
//!
//! The file is embedded beside std's sources, so the build ID fixes both. A
//! build takes each line as it stands, and hashes nothing: that the lines hold
//! for the sources is what `every_line_of_std_holds` tests, and that they are
//! what the prover proves is what `cargo xtask verify-std --check` runs in CI.

use std::sync::OnceLock;

use cheby_iface::{DefId, ItemSig, ModuleId};
use cheby_mir::ProvedPairs;

use super::pairs::embedded;
use super::{Pair, ProofFile, parse};
use crate::frontend::Frontend;

/// The text of `std/cheby.proofs`.
const TEXT: &str = include_str!("../../../../std/cheby.proofs");

/// The lines of std's file, which are all of pairs: a module of std is not
/// verified (D-3042).
#[must_use]
pub fn std_file() -> &'static ProofFile {
    static FILE: OnceLock<ProofFile> = OnceLock::new();
    FILE.get_or_init(|| parse(TEXT))
}

/// The proved pairs of std whose type and interface `front` has loaded, with
/// those of the interfaces that they embed.
pub(crate) fn std_pairs(front: &Frontend) -> ProvedPairs {
    let mut out = Vec::new();
    for pair in std_file().pairs.keys() {
        if let Some((iface, ty)) = in_front(front, pair) {
            out.extend(embedded(front, iface).into_iter().map(|of| (of, ty)));
        }
    }
    ProvedPairs::of_std(out)
}

/// The interface and the type of `pair` in `front`: `None` when the build
/// loads no module of one.
pub(super) fn in_front(front: &Frontend, pair: &Pair) -> Option<(DefId, DefId)> {
    let find = |path: &str, wanted: fn(&ItemSig) -> bool| {
        let (module, name) = match path.rsplit_once("::") {
            Some((module, name)) => {
                let path = crate::parse_module_path(module)?;
                (front.modules.find(&path)?, name)
            }
            None => (ModuleId::BUILTIN, path),
        };
        let own = front.set.get(module)?;
        own.items
            .iter_enumerated()
            .find(|(_, item)| wanted(&item.sig) && front.globals.names.get(item.name) == name)
            .map(|(index, _)| DefId::new(module, index))
    };
    let iface = find(&pair.interface, |sig| matches!(sig, ItemSig::Interface(_)))?;
    let ty = find(&pair.ty, |sig| matches!(sig, ItemSig::Type(_)))?;
    Some((iface, ty))
}
