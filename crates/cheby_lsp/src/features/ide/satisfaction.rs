//! What a type satisfies and nearly satisfies (G2-Q2 to G2-Q5, D-2150 to
//! D-2153): one computation that hover, the interface lenses,
//! implementation, `declaration` and "Satisfy interface…" read.
//!
//! [`compute`] runs the type against every candidate interface visible
//! from a viewpoint, with one `interfaces_of` call. [`satisfaction`]
//! memoizes it per snapshot in [`Memo`](crate::features::Memo), keyed by
//! the type's module and the type, with that module as the viewpoint
//! (G2-Q4, D-2152). Readers sort and cap; [`nameable`] is the filter that
//! keeps what the cursor's module can name. Reasons stay structured in
//! [`Near::err`] and are rendered per request by [`reason_line`], so
//! names read as the cursor's module writes them (G2-Q6, D-2154).
//!
//! A builtin type's module, here, is its home module (`builtin::HOMES`,
//! §8.2, D-447), where its functions are: the viewpoint of its
//! satisfaction and where a missing function is looked for. A builtin
//! type is never a type of the session's own modules, whatever its home,
//! so it has no near miss, in a std checkout too (D-2170).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use cheby_driver::analysis::{
    DefId, DefKind, ItemSig, ModuleId, ModuleInterface, ModulePath, ModuleView, Namespace,
    PackageId, ParamIdx, Reason, Snapshot, Ty, TyKind, Unsatisfied, Verdict, Vis, builtin,
    implementors, interface_fns, interfaces_of, reason_text,
};

use crate::features::{Analyzed, CancelToken, RequestError};

/// What a type satisfies, unsorted and uncapped: readers sort and cap.
#[derive(Clone, Debug, Default)]
pub(crate) struct Satisfaction {
    /// The interfaces it satisfies.
    pub satisfied: Vec<Satisfied>,
    /// The interfaces it nearly satisfies.
    pub near: Vec<Near>,
}

/// An interface the type satisfies, under `when` (D-064).
#[derive(Clone, Debug)]
pub(crate) struct Satisfied {
    /// The interface.
    pub iface: DefId,
    /// The satisfying functions, in `interface_fns` order.
    pub fns: Vec<DefId>,
    /// The conditions on the type's parameters: each must satisfy its
    /// interface.
    pub when: Vec<(ParamIdx, DefId)>,
}

/// An interface the type nearly satisfies (G2-Q2, D-2150).
#[derive(Clone, Debug)]
pub(crate) struct Near {
    /// The interface.
    pub iface: DefId,
    /// Why it is near.
    pub kind: NearKind,
    /// The solver's reason, rendered per request by `reason_line`.
    pub err: Unsatisfied,
}

/// Why an interface is nearly satisfied (G2-Q2, D-2150).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NearKind {
    /// The one interface function the type's home module lacks (G2-Q2, D-2150):
    /// the solver names only the first, so `compute` looks every function
    /// up by name in the home module (the type's module, or a builtin
    /// type's `builtin::HOMES` home), and keeps the miss only when exactly
    /// one is missing and another is there.
    Missing {
        /// The interface function that is missing.
        missing: DefId,
    },
    /// A function is there but less visible than the type (D-164).
    LessVisible,
    /// A function is there with another signature, and is not a function
    /// for another type of the module (D-045, D-2169).
    Signature,
    /// A function is there, but nothing determines one of its type
    /// variables (D-504).
    Undetermined,
}

/// Per snapshot, in `Memo` (step 0), keyed by (the type's module, type) (G2-Q4, D-2152).
#[derive(Debug, Default)]
pub(crate) struct SatisfactionMemo(Mutex<BTreeMap<(ModuleId, DefId), Arc<Satisfaction>>>);

/// Unmemoized: `ty` against every candidate interface visible from
/// `viewpoint`. `from` lends its tree and resolution to `query_input`.
/// `None` when `query_input` is `None` (`from` has no tree or
/// resolution, or is a view of another snapshot).
///
/// The candidates are every interface of the snapshot's modules, the
/// builtin `Show` included, that is not hidden and that `viewpoint` sees:
/// `pub`, package-visible in `viewpoint`'s package, or `priv` in
/// `viewpoint` itself. Empty interfaces never appear (D-166). Near misses
/// are kept only for a type of the session's own modules (G2-Q3, D-2151),
/// never for a builtin type (D-2170), with a reason of G2-Q2 (D-2150), and
/// never for a signature that is a function for another type of the
/// module (D-045, D-2169). A `Missing` one is kept only when every other
/// function of the interface that the home module has by name can count
/// for the type (D-2169). Both read "for another type" the same way
/// ([`for_other_type`]), so the answer does not depend on the order of
/// the interface's functions.
pub(crate) fn compute(
    snapshot: &Snapshot,
    from: ModuleView<'_>,
    viewpoint: ModuleId,
    ty: DefId,
) -> Option<Satisfaction> {
    let input = snapshot.query_input(from.id(), from)?;
    let mut out = Satisfaction::default();
    let interfaces = snapshot.interfaces();
    let Some(ItemSig::Type(def)) = interfaces
        .get(ty.module)
        .and_then(|iface| iface.item(ty.index))
        .filter(|item| item.kind == DefKind::Type)
        .map(|item| &item.sig)
    else {
        return Some(out);
    };
    let types = &snapshot.globals().types;
    let generics = &def.generics;
    let args: Box<[Ty]> = generics
        .params
        .iter_enumerated()
        .map(|(param, _)| types.param(param))
        .collect();
    let self_ty = types.named(ty, args);
    let candidates = candidates(snapshot, viewpoint);
    let verdicts = interfaces_of(&input, generics, self_ty, &candidates).unwrap_or_else(|_| {
        // One interface the solver cannot read must not hide the others.
        candidates
            .iter()
            .filter_map(|&iface| interfaces_of(&input, generics, self_ty, &[iface]).ok())
            .flatten()
            .collect()
    });
    let home = home_of(snapshot, ty);
    // A builtin type is never own, whatever its home (D-2170).
    let own = ty.module != ModuleId::BUILTIN
        && snapshot.module(ty.module).is_some_and(ModuleView::is_own);
    let home_iface = home.and_then(|home| interfaces.get(home));
    for (iface, verdict) in verdicts {
        match verdict {
            Verdict::Yes { fns, when } => out.satisfied.push(Satisfied { iface, fns, when }),
            Verdict::No(err) => {
                if !own || err.ty != self_ty {
                    continue;
                }
                let Some(kind) = near_kind(snapshot, home_iface, ty, iface, &err) else {
                    continue;
                };
                out.near.push(Near { iface, kind, err });
            }
        }
    }
    Some(out)
}

/// Memoized `compute`, with the type's own module as the viewpoint (G2-Q4, D-2152). A `None` from
/// `compute` is answered as an empty `Satisfaction` and never memoized,
/// so a view with no tree cannot fix an empty answer for the snapshot.
pub(crate) fn satisfaction(
    analyzed: &Analyzed,
    from: ModuleView<'_>,
    ty: DefId,
) -> Arc<Satisfaction> {
    let key = (ty.module, ty);
    let memo = &analyzed.memo.satisfaction.0;
    if let Some(found) = memo
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
    {
        return Arc::clone(found);
    }
    let snapshot = &*analyzed.snapshot;
    let viewpoint = home_of(snapshot, ty).unwrap_or(ty.module);
    // Computed outside the lock, so other types' requests do not wait; a
    // second computation of the same type keeps the first answer.
    let Some(computed) = compute(snapshot, from, viewpoint, ty) else {
        return Arc::new(Satisfaction::default());
    };
    let mut memo = memo.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(memo.entry(key).or_insert_with(|| Arc::new(computed)))
}

/// Whether the cursor's module can name `iface` (G2-Q4's (D-2152) reader filter).
pub(crate) fn nameable(snapshot: &Snapshot, from: ModuleView<'_>, iface: DefId) -> bool {
    can_name(snapshot, from, iface)
}

/// One line on why `near` holds, spelled as `from` writes names.
pub(crate) fn reason_line(
    snapshot: &Snapshot,
    from: ModuleView<'_>,
    ty: DefId,
    near: &Near,
) -> Option<String> {
    let input = snapshot.query_input(from.id(), from)?;
    let item = snapshot.interfaces().get(ty.module)?.item(ty.index)?;
    let ItemSig::Type(def) = &item.sig else {
        return None;
    };
    Some(reason_text(&input, &def.generics, &near.err))
}

/// A type that satisfies an interface, for implementation and the interface's hover.
#[derive(Clone, Debug)]
pub(crate) struct Satisfier {
    /// The type.
    pub ty: DefId,
    /// Its satisfying functions, in `interface_fns` order.
    pub fns: Vec<DefId>,
}

/// Every satisfier of `iface` that `from` may list (G2-Q4, D-2152), in its order.
///
/// The types are those of every loaded module and the builtin types with
/// a home (`builtin::HOMES`) that `from` can name and that are not hidden,
/// with conditional answers (D-064). They come in four groups, the
/// session's own modules, dependencies, std, builtin, each by module path
/// as the package writes it, a dependency's with the key of
/// `[dependencies]` (D-238, D-2172), compared segment by segment, then by
/// name.
/// A module the solver cannot read for all its types at once is read type
/// by type, so one bad type hides only itself; a type it cannot read at
/// all is left out silently. Empty when `from` lends no tree.
///
/// # Errors
///
/// `Cancelled` on `$/cancelRequest`, checked per module scanned.
pub(crate) fn satisfiers(
    analyzed: &Analyzed,
    from: ModuleView<'_>,
    iface: DefId,
    cancel: &CancelToken,
) -> Result<Vec<Satisfier>, RequestError> {
    let snapshot = &*analyzed.snapshot;
    let Some(input) = snapshot.query_input(from.id(), from) else {
        return Ok(Vec::new());
    };
    let interfaces = snapshot.interfaces();
    let mut found: Vec<(OrderKey<'_>, Satisfier)> = Vec::new();
    for &module in snapshot.all_ids() {
        cancel.check()?;
        let Some(module_iface) = interfaces.get(module) else {
            continue;
        };
        let types: Vec<DefId> = if module == ModuleId::BUILTIN {
            builtin::HOMES.iter().map(|&(def, _)| def).collect()
        } else {
            module_iface
                .items
                .iter_enumerated()
                .filter(|&(index, item)| {
                    item.kind == DefKind::Type && module_iface.is_current(index)
                })
                .map(|(index, _)| DefId::new(module, index))
                .filter(|&def| can_name(snapshot, from, def))
                .collect()
        };
        if types.is_empty() {
            continue;
        }
        let verdicts = implementors(&input, iface, &types).unwrap_or_else(|_| {
            // One type the solver cannot read must not hide the others.
            types
                .iter()
                .filter_map(|&ty| implementors(&input, iface, &[ty]).ok())
                .flatten()
                .collect()
        });
        for (ty, verdict) in verdicts {
            let Verdict::Yes { fns, .. } = verdict else {
                continue;
            };
            found.push((order_key(snapshot, ty), Satisfier { ty, fns }));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found.into_iter().map(|(_, satisfier)| satisfier).collect())
}

/// What `func` makes satisfy what (G2-Q5, D-2153).
#[derive(Clone, Debug)]
#[expect(
    clippy::struct_field_names,
    reason = "`provided` is the contract's name for the interface function (G2 plan §1.1)"
)]
pub(crate) struct Provided {
    /// The type that satisfies.
    pub ty: DefId,
    /// The interface it satisfies.
    pub iface: DefId,
    /// The interface function `func` stands for, which `declaration` answers.
    pub provided: DefId,
    /// The conditions on the type's parameters (D-064).
    pub when: Vec<(ParamIdx, DefId)>,
}

/// Over `satisfaction`, so memoized. Its callers hold an `Analyzed`:
/// hover, the provides lens, and `ide::nav::declaration` (G2-Q5, D-2153),
/// which gains an `analyzed` parameter that `handlers/nav.rs` passes.
///
/// The types are those of `func`'s module (D-045), in item order, then
/// the builtin types homed there (D-447), each with the satisfied
/// interfaces whose functions hold `func`. Unfiltered: a reader leaves out
/// what its cursor cannot name (G2-Q4, D-2152). Empty for anything but a
/// function.
pub(crate) fn provided_by(analyzed: &Analyzed, from: ModuleView<'_>, func: DefId) -> Vec<Provided> {
    let snapshot = &*analyzed.snapshot;
    let interfaces = snapshot.interfaces();
    let Some(module) = interfaces.get(func.module) else {
        return Vec::new();
    };
    if module
        .item(func.index)
        .is_none_or(|item| item.kind != DefKind::Fn)
    {
        return Vec::new();
    }
    let homed = snapshot
        .table()
        .get(func.module)
        .map_or_default(|info| builtin::homed_at(&info.path));
    let types: Vec<DefId> = module
        .items
        .iter_enumerated()
        .filter(|&(index, item)| {
            item.kind == DefKind::Type && module.is_current(index) && !module.is_hidden(index)
        })
        .map(|(index, _)| DefId::new(func.module, index))
        .chain(homed)
        .collect();
    let item_of = |d: DefId| interfaces.get(d.module).and_then(|i| i.item(d.index));
    let mut out = Vec::new();
    for ty in types {
        let found = satisfaction(analyzed, from, ty);
        for satisfied in &found.satisfied {
            let Some(at) = satisfied.fns.iter().position(|&f| f == func) else {
                continue;
            };
            let Ok(fns) = interface_fns(satisfied.iface, &item_of) else {
                continue;
            };
            let Some(&provided) = fns.get(at) else {
                continue;
            };
            out.push(Provided {
                ty,
                iface: satisfied.iface,
                provided,
                when: satisfied.when.clone(),
            });
        }
    }
    out
}

/// The interfaces `viewpoint` sees, in module and item order: `compute`'s
/// candidates.
fn candidates(snapshot: &Snapshot, viewpoint: ModuleId) -> Vec<DefId> {
    let table = snapshot.table();
    let package_of = |module: ModuleId| table.get(module).map(|info| info.package);
    let at = package_of(viewpoint);
    let mut out = Vec::new();
    for &module in snapshot.all_ids() {
        let Some(iface) = snapshot.interfaces().get(module) else {
            continue;
        };
        for (index, item) in iface.items.iter_enumerated() {
            if item.kind != DefKind::Interface || !iface.is_current(index) || iface.is_hidden(index)
            {
                continue;
            }
            let visible = match item.vis {
                Vis::Pub => true,
                Vis::Package => at.is_some() && package_of(module) == at,
                Vis::Priv => module == viewpoint,
            };
            if visible {
                out.push(DefId::new(module, index));
            }
        }
    }
    out
}

/// The module whose functions count for `ty`: its own, or a builtin
/// type's home (§8.2, D-447). `None` for a builtin type with no home, such
/// as `Never`, or whose home the run did not load.
fn home_of(snapshot: &Snapshot, ty: DefId) -> Option<ModuleId> {
    if ty.module != ModuleId::BUILTIN {
        return Some(ty.module);
    }
    let &(_, segment) = builtin::HOMES.iter().find(|&&(def, _)| def == ty)?;
    snapshot.table().find(&builtin::home_path(segment))
}

/// Which near miss `err` makes of `iface` for `ty`, if any (G2-Q2,
/// D-2150). `home` is the interface of `ty`'s home module.
fn near_kind(
    snapshot: &Snapshot,
    home: Option<&ModuleInterface>,
    ty: DefId,
    iface: DefId,
    err: &Unsatisfied,
) -> Option<NearKind> {
    match &err.reason {
        Reason::Missing { .. } => {
            let missing = only_missing(snapshot, home?, ty, iface)?;
            Some(NearKind::Missing { missing })
        }
        Reason::LessVisible { .. } => Some(NearKind::LessVisible),
        Reason::Signature { func, actual, .. } => {
            let types = &snapshot.globals().types;
            let TyKind::Fn { params, .. } = types.kind(*actual) else {
                return Some(NearKind::Signature);
            };
            let required = func.map(|func| interface_params(snapshot, func));
            (!for_other_type(snapshot, ty, required.as_deref(), params))
                .then_some(NearKind::Signature)
        }
        Reason::Undetermined { .. } => Some(NearKind::Undetermined),
        Reason::KeyFunction { .. }
        | Reason::CallSiteFunction { .. }
        | Reason::GatedFunction { .. }
        | Reason::HomeNotInDeps { .. }
        | Reason::NoModule
        | Reason::Param { .. }
        | Reason::Dyn { .. }
        | Reason::Element { .. }
        | Reason::Bound { .. }
        | Reason::Descriptor { .. }
        | Reason::TooDeep => None,
    }
}

/// The one function of `iface` that `home` has no function of its name
/// for, when exactly one is missing and at least one other is there. The
/// solver names only the first missing function, so each is looked up
/// here (G2-Q2, D-2150). `None` too when a function there by name cannot
/// count for `ty` (D-2169): it names another type of the module where the
/// interface function has `Self`, so it is for that type (D-045), or it is
/// a key or call-site function (D-1593, D-1630), so adding the missing one
/// would not make `ty` satisfy `iface`, whatever the order of the
/// interface's functions.
fn only_missing(
    snapshot: &Snapshot,
    home: &ModuleInterface,
    ty: DefId,
    iface: DefId,
) -> Option<DefId> {
    let interfaces = snapshot.interfaces();
    let read = |def: DefId| interfaces.get(def.module).and_then(|i| i.item(def.index));
    let fns = interface_fns(iface, &read).ok()?;
    if fns.len() < 2 {
        return None;
    }
    let mut missing = Vec::new();
    for &f in &fns {
        let found = read(f).and_then(|f| {
            home.lookup(Namespace::Value, f.name)
                .filter(|&found| !home.is_hidden(found))
                .and_then(|found| home.item(found))
                .filter(|found| found.kind == DefKind::Fn)
        });
        match found {
            None => missing.push(f),
            Some(found) if !can_count(snapshot, ty, f, &found.sig) => return None,
            Some(_) => {}
        }
    }
    match missing.as_slice() {
        &[only] => Some(only),
        _ => None,
    }
}

/// Whether a function of `ty`'s home module with the signature `sig` can
/// count for `ty` as the interface function `func` (D-2169): it is not
/// for another type of the module ([`for_other_type`], D-045), and it is
/// no key function (D-1593), no call-site function without `counts`
/// (D-1630, D-2519) and no gated function (D-2504), which never count. A
/// signature with an error, which its own module reports, is left to the
/// solver.
fn can_count(snapshot: &Snapshot, ty: DefId, func: DefId, sig: &ItemSig) -> bool {
    let ItemSig::Fn(sig) = sig else {
        return true;
    };
    if sig.initializer.is_some()
        || sig.capability.is_some()
        || (sig.call_site.is_some() && !sig.call_site_counts)
    {
        return false;
    }
    let found: Box<[Ty]> = sig.params.iter().map(|p| p.ty).collect();
    !for_other_type(
        snapshot,
        ty,
        Some(&interface_params(snapshot, func)),
        &found,
    )
}

/// The parameter types of the interface function `func`, where every type
/// parameter is `Self`: an interface and its functions have no type
/// parameters of their own (D-165). Empty when `func` cannot be read, so
/// that no position has `Self`.
fn interface_params(snapshot: &Snapshot, func: DefId) -> Box<[Ty]> {
    match snapshot
        .interfaces()
        .get(func.module)
        .and_then(|iface| iface.item(func.index))
        .map(|item| &item.sig)
    {
        Some(ItemSig::InterfaceFn(sig)) => sig.param_tys().collect(),
        Some(
            ItemSig::Fn(_)
            | ItemSig::Type(_)
            | ItemSig::Ctor(_)
            | ItemSig::Alias(_)
            | ItemSig::Const(_)
            | ItemSig::Interface(_)
            | ItemSig::Test
            | ItemSig::Error,
        )
        | None => Box::new([]),
    }
}

/// Whether a found function with the parameter types `found` is for
/// another type of `ty`'s module (D-045, D-2169): at a position where the
/// interface function's parameters `required` have `Self`, it names
/// another type of the module, so its `Self` argument is that type and
/// its signature says nothing about `ty`. `None` stands for an
/// operator's function, which has `Self` in every parameter. A parameter
/// that names another type where the interface has no `Self`, as `Point`
/// in `contains(r: Rect, p: Point)` for `contains(Self, Point)`, does not
/// make it so. Nor does one whose shape differs from the interface's where
/// `Self` is nested, as `total(s: Second)` for `total(List<Self>)`: no
/// `Self` position is reached, so the found function says nothing about
/// whose it is. Any `Self` position counts, not only the first: for
/// `same(Self, Self)`, `same(r: Rect, p: Point)` is `Point`'s as much as
/// `Rect`'s, so it counts for neither. Narrower than the checker's
/// `other_type_of_module`, which looks at every parameter, but only after
/// the solver has found a mismatch. Never for a builtin type.
fn for_other_type(snapshot: &Snapshot, ty: DefId, required: Option<&[Ty]>, found: &[Ty]) -> bool {
    if ty.module == ModuleId::BUILTIN {
        return false;
    }
    match required {
        Some(required) => required
            .iter()
            .zip(found)
            .any(|(&required, &found)| names_other_at_self(snapshot, ty, required, found)),
        None => found
            .iter()
            .any(|&found| is_other_type(snapshot, ty, found)),
    }
}

/// Whether `found` names another type of `ty`'s module where the
/// interface function's type `required` has `Self`, walking the two
/// types in step. Every type parameter there is `Self` (D-165).
fn names_other_at_self(snapshot: &Snapshot, ty: DefId, required: Ty, found: Ty) -> bool {
    let types = &snapshot.globals().types;
    let any = |required: &[Ty], found: &[Ty]| {
        required.len() == found.len()
            && required
                .iter()
                .zip(found)
                .any(|(&r, &f)| names_other_at_self(snapshot, ty, r, f))
    };
    let found_kind = types.kind(found);
    match types.kind(required) {
        TyKind::Param(_) => is_other_type(snapshot, ty, found),
        TyKind::Named { def, args } => {
            matches!(found_kind, TyKind::Named { def: other, args: found }
                if other == def && any(args, found))
        }
        TyKind::Dyn { iface, args } => {
            matches!(found_kind, TyKind::Dyn { iface: other, args: found }
                if other == iface && any(args, found))
        }
        TyKind::Tuple(parts) => matches!(found_kind, TyKind::Tuple(found) if any(parts, found)),
        TyKind::Fn { params, ret } => {
            matches!(found_kind, TyKind::Fn { params: found, ret: found_ret }
                if any(params, found) || names_other_at_self(snapshot, ty, *ret, *found_ret))
        }
        TyKind::Error | TyKind::Never => false,
    }
}

/// Whether `found` is another type of `ty`'s module, with any arguments.
fn is_other_type(snapshot: &Snapshot, ty: DefId, found: Ty) -> bool {
    matches!(snapshot.globals().types.kind(found), TyKind::Named { def: other, .. }
        if other.module == ty.module && *other != ty)
}

/// Whether the module `from` can name the item `def`: an item of the
/// builtin module or of `from` itself, or one of a module the package can
/// import that is `pub`, or package-visible in `from`'s package. Never a
/// hidden item.
///
/// `from` is a module of the session's own package, std's in a std
/// checkout: "the package can import" is read from the root package's
/// manifest (`Snapshot::written_path`), which says nothing of what a
/// dependency's module may import. A view of a dependency or of std in a
/// package session lends no tree today, so no reader asks for one.
fn can_name(snapshot: &Snapshot, from: ModuleView<'_>, def: DefId) -> bool {
    let Some(iface) = snapshot.interfaces().get(def.module) else {
        return false;
    };
    let Some(item) = iface.item(def.index) else {
        return false;
    };
    if iface.is_hidden(def.index) {
        return false;
    }
    if def.module == ModuleId::BUILTIN || def.module == from.id() {
        return true;
    }
    if snapshot.written_path(def.module).is_none() {
        return false;
    }
    let table = snapshot.table();
    match item.vis {
        Vis::Pub => true,
        Vis::Package => {
            let package = |module: ModuleId| table.get(module).map(|info| info.package);
            package(def.module).is_some() && package(def.module) == package(from.id())
        }
        Vis::Priv => false,
    }
}

/// Where an item goes in `satisfiers`' order (G2-Q4, D-2152), and in the
/// order of a type's interfaces in implementation (D-2173): its group, its
/// module's written path, its name.
pub(crate) type OrderKey<'n> = (Group, Option<ModulePath>, &'n str);

/// The order key of the item `def`: its module's group, the path as the
/// package writes it, `None` only for the builtin module, and its name.
pub(crate) fn order_key(snapshot: &Snapshot, def: DefId) -> OrderKey<'_> {
    let names = &snapshot.globals().names;
    let name = snapshot
        .interfaces()
        .get(def.module)
        .and_then(|iface| iface.item(def.index))
        .map_or("", |item| names.get(item.name));
    (
        group_of(snapshot, def.module),
        snapshot.written_path(def.module),
        name,
    )
}

/// The type an alias names by its head, as `List` for `type Names =
/// List<String>`: what hover and implementation answer for the alias
/// (G2 plan §3.3, P-9; D-2173). `None` for an alias of a tuple, a
/// function type or a `dyn` type, which name no declared type, and for
/// anything but an alias.
pub(crate) fn alias_head(snapshot: &Snapshot, alias: DefId) -> Option<DefId> {
    let item = snapshot.interfaces().get(alias.module)?.item(alias.index)?;
    let ItemSig::Alias(def) = &item.sig else {
        return None;
    };
    match snapshot.globals().types.kind(def.target) {
        TyKind::Named { def, .. } => Some(*def),
        TyKind::Error
        | TyKind::Never
        | TyKind::Tuple(_)
        | TyKind::Fn { .. }
        | TyKind::Param(_)
        | TyKind::Dyn { .. } => None,
    }
}

/// The groups of `satisfiers`, in their order (G2-Q4, D-2152).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Group {
    /// The session's own modules (D-1700).
    Own,
    /// Other packages' modules.
    Dependency,
    /// Std's modules.
    Std,
    /// The builtin module.
    Builtin,
}

/// The group of `module`'s types.
fn group_of(snapshot: &Snapshot, module: ModuleId) -> Group {
    if module == ModuleId::BUILTIN {
        return Group::Builtin;
    }
    if snapshot.module(module).is_some_and(ModuleView::is_own) {
        return Group::Own;
    }
    let std = snapshot
        .table()
        .get(module)
        .is_some_and(|info| info.package == PackageId::STD);
    if std { Group::Std } else { Group::Dependency }
}

#[cfg(test)]
#[path = "satisfaction_tests.rs"]
mod tests;
