//! `textDocument/implementation` (X §2.5) over `satisfaction`: on an
//! interface, the types that satisfy it; on an interface function, the
//! functions that provide it; on a type, the interfaces it satisfies that
//! the cursor's module can name (G2-Q4, D-2152), and on an alias those of
//! the type it names by its head, as hover does (D-2173). An empty
//! interface answers no target (D-166); anything else, and a cursor for
//! which nothing is found, `None` (X §1.4). The occurrence is picked as
//! definition picks it, so at an operator or the braces of `{x}`, which
//! have no identifier, it is the implicit one, the interface function
//! called (D-2173).
//!
//! The types of an interface come from [`satisfiers`], in its order:
//! own modules, dependencies, std, builtin, each by module path as the
//! package writes it, then by name (G2-Q4, D-2152). That lists every
//! satisfier the cursor's module can name, so it can differ from hover on
//! the type, which reads the type's own module (D-2172). A type's
//! interfaces come in the same order (D-2173). A function comes once, at
//! the first type it satisfies for, since one generic function may serve
//! several types (D-2172). A
//! builtin type leads to its home module's file at offset 0, as
//! definition leads there (X §2.2, §7.6), and the builtin `Show`, which
//! has no place, to nothing (D-1478). The targets are definition's,
//! through [`nav::item_targets`], which parses a std file once per
//! snapshot.

use cheby_driver::analysis::{DefId, DefKind, ItemSig, ModuleView, TextSize, interface_fns};

use crate::features::ide::nav::{self, NavAnswer, NavTarget};
use crate::features::ide::satisfaction::{
    alias_head, nameable, order_key, satisfaction, satisfiers,
};
use crate::features::index::{Meaning, SymbolEntry};
use crate::features::{Analyzed, CancelToken, RequestError};

/// The implementation targets at `offset` of `view`, in order, with the
/// text at the cursor that names what is listed. `None` when the cursor
/// names no interface, interface function, type or alias of a declared
/// type, or when nothing is found for it; no target for an empty
/// interface.
///
/// A record type's name in an expression names its constructor too, which
/// is one name token with the type (F §5.3), so it answers as the type
/// does. A variant named as its type, as in `type Id { Id(Int) }`, has a
/// token of its own and answers `None`, as any variant does (X §1.5).
///
/// # Errors
///
/// `Cancelled` on `$/cancelRequest`, checked per module scanned and per
/// target.
pub(crate) fn implementation(
    analyzed: &Analyzed,
    view: ModuleView<'_>,
    offset: TextSize,
    cancel: &CancelToken,
) -> Result<Option<NavAnswer>, RequestError> {
    cancel.check()?;
    let Some(picked) = nav::pick(analyzed.index(), view, offset) else {
        return Ok(None);
    };
    let ((Some(def), _)
    | (
        None,
        Some(&SymbolEntry {
            meaning: Meaning::Item(def),
            ..
        }),
    )) = (picked.hidden, picked.entries.first().copied())
    else {
        return Ok(None);
    };
    let snapshot = &*analyzed.snapshot;
    let interfaces = snapshot.interfaces();
    let item_of = |d: DefId| interfaces.get(d.module).and_then(|i| i.item(d.index));
    let Some(item) = item_of(def) else {
        return Ok(None);
    };
    let found: Vec<DefId> = match item.kind {
        DefKind::Interface => {
            let Ok(fns) = interface_fns(def, &item_of) else {
                return Ok(None);
            };
            if fns.is_empty() {
                // Satisfied by every type, so a list is noise (X §2.5).
                return Ok(Some(NavAnswer {
                    origin: picked.origin,
                    targets: Vec::new(),
                }));
            }
            satisfiers(analyzed, view, def, cancel)?
                .into_iter()
                .map(|s| s.ty)
                .collect()
        }
        DefKind::InterfaceFn => {
            let Some(iface) = item.parent.map(|parent| DefId::new(def.module, parent)) else {
                return Ok(None);
            };
            // `k` counts the functions of embedded interfaces too, as
            // `fns` lists them (D-1552).
            let Some(k) = interface_fns(iface, &item_of)
                .ok()
                .and_then(|fns| fns.iter().position(|&f| f == def))
            else {
                return Ok(None);
            };
            satisfiers(analyzed, view, iface, cancel)?
                .into_iter()
                .filter_map(|s| s.fns.get(k).copied())
                .collect()
        }
        DefKind::Type => nameable_interfaces(analyzed, view, def, cancel)?,
        DefKind::Ctor => {
            let ItemSig::Ctor(ctor) = &item.sig else {
                return Ok(None);
            };
            let ty = DefId::new(def.module, ctor.ty);
            // The same name token, as rename's `record_twin` tells them.
            let record = item.span.is_some() && item_of(ty).is_some_and(|ty| ty.span == item.span);
            if !record {
                return Ok(None);
            }
            nameable_interfaces(analyzed, view, ty, cancel)?
        }
        // As hover answers: the type the alias names by its head, and
        // nothing for a tuple, function or `dyn` type (D-2173).
        DefKind::Alias => {
            let Some(head) = alias_head(snapshot, def) else {
                return Ok(None);
            };
            nameable_interfaces(analyzed, view, head, cancel)?
        }
        DefKind::Fn | DefKind::Const | DefKind::Test | DefKind::Check => return Ok(None),
    };
    let mut out: Vec<NavTarget> = Vec::new();
    for def in found {
        for target in nav::item_targets(analyzed, def, cancel)? {
            if !out.contains(&target) {
                out.push(target);
            }
        }
    }
    // Nothing found is `null` (X §1.4); only an empty interface lists
    // nothing (D-166).
    Ok((!out.is_empty()).then_some(NavAnswer {
        origin: picked.origin,
        targets: out,
    }))
}

/// The interfaces the type `ty` satisfies that `view` can name (G2-Q4,
/// D-2152), in the order of `satisfiers`: by group, by module path as
/// written, then by name (D-2173).
fn nameable_interfaces(
    analyzed: &Analyzed,
    view: ModuleView<'_>,
    ty: DefId,
    cancel: &CancelToken,
) -> Result<Vec<DefId>, RequestError> {
    cancel.check()?;
    let snapshot = &*analyzed.snapshot;
    let mut found: Vec<DefId> = satisfaction(analyzed, view, ty)
        .satisfied
        .iter()
        .map(|s| s.iface)
        .filter(|&iface| nameable(snapshot, view, iface))
        .collect();
    found.sort_by_cached_key(|&iface| order_key(snapshot, iface));
    Ok(found)
}

#[cfg(test)]
#[path = "implementation_tests.rs"]
mod tests;
