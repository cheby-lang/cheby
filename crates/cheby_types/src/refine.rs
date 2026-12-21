//! The shapes of the refined aliases in written types (§4.4.2, §4.4.3,
//! D-2523, D-2524, D-2718).
//!
//! A refined alias is transparent: its type is the aliased type (D-2528),
//! so a lowered [`cheby_iface::Ty`] does not say where one was written. The places
//! that check one, a parameter, a return type, a field, an annotated
//! binding, a closure's parameter and a constant, read the written type
//! here instead, as a [`Refine`]: what to check, and where inside the
//! value. An alias of this module is expanded from the tree, one of a
//! dependency from the shape its interface holds (D-246).

use cheby_iface::{
    CtorFields, DefId, DefIndex, DefKind, Ice, IfaceItem, ItemSig, ModuleInterface, Refine,
    TypeDefKind, builtin,
};
use cheby_resolve::Res;
use cheby_syntax::NodeId;
use cheby_syntax::ast::{AstNode, Item, Type};
use rustc_hash::FxHashMap;

use crate::TypesInput;

/// The checks that a value crossing the written type `ty` gets, with
/// its paths resolved in `paths`. `None` when it names no refined alias.
pub(crate) fn shape_of(
    input: &TypesInput<'_>,
    ty: Type<'_>,
    paths: &FxHashMap<NodeId, Res>,
) -> Result<Option<Refine>, Ice> {
    walk(input, ty, paths, false, &mut Vec::new())
}

/// The shape of the definition of this module's alias `decl`, with its
/// type parameters as [`Refine::Param`] leaves and without the alias's
/// own condition, for its interface (D-2718). `None` when a use of the
/// alias could not check anything inside the value.
pub(crate) fn alias_shape(
    input: &TypesInput<'_>,
    index: DefIndex,
    ty: Type<'_>,
) -> Result<Option<Refine>, Ice> {
    walk(input, ty, &input.resolved.sig_paths, true, &mut vec![index])
}

/// The checks of the refined aliases that `shape` names, and the
/// constructors of the named types that its walk reads, through the fields
/// that hold their type arguments, each once (D-2718): what reachability
/// follows from a place that checks `shape`.
pub(crate) fn reaches(
    input: &TypesInput<'_>,
    own: &ModuleInterface,
    shape: &Refine,
) -> Result<(Vec<DefId>, Vec<DefId>), Ice> {
    let mut out = Vec::new();
    let mut ctors = Vec::new();
    let mut seen: Vec<Refine> = Vec::new();
    let mut work = vec![shape.clone()];
    while let Some(next) = work.pop() {
        if seen.contains(&next) {
            continue;
        }
        seen.push(next.clone());
        let mut found: Vec<Refine> = Vec::new();
        next.walk(&mut |s| found.push(s.clone()));
        for s in found {
            match s {
                Refine::Check { alias, .. } => {
                    if let Some(check) = alias_check(input, own, alias)?
                        && !out.contains(&check)
                    {
                        out.push(check);
                    }
                }
                Refine::Named { def, ref args } => {
                    for ctor in ctors_of(input, own, def)? {
                        if !ctors.contains(&ctor) {
                            ctors.push(ctor);
                        }
                        let ItemSig::Ctor(sig) = &input.item(own, ctor)?.sig else {
                            continue;
                        };
                        let tys: Vec<cheby_iface::Ty> = match &sig.fields {
                            CtorFields::Unit => Vec::new(),
                            CtorFields::Positional(tys) => tys.to_vec(),
                            CtorFields::Named(fields) => fields.iter().map(|&(_, t)| t).collect(),
                        };
                        let is_adt = |d: DefId| is_adt(input, own, d);
                        for ty in tys {
                            if let Some(inner) =
                                Refine::of_ty(&input.globals.types, ty, args, &is_adt)
                                && !seen.contains(&inner)
                            {
                                work.push(inner);
                            }
                        }
                    }
                }
                Refine::Param(_)
                | Refine::List(_)
                | Refine::Set(_)
                | Refine::Map { .. }
                | Refine::Tuple(_) => {}
            }
        }
    }
    Ok((out, ctors))
}

/// The check of the refined alias `alias`'s condition, `<Alias>$where`
/// (D-2675). `None` for an alias with an error.
pub(crate) fn alias_check(
    input: &TypesInput<'_>,
    own: &ModuleInterface,
    alias: DefId,
) -> Result<Option<DefId>, Ice> {
    let ItemSig::Alias(def) = &input.item(own, alias)?.sig else {
        return Ok(None);
    };
    let Some(refinement) = &def.refinement else {
        return Ok(None);
    };
    let iface = if alias.module == input.module {
        Some(own)
    } else {
        input.deps.get(alias.module)
    };
    Ok(iface.and_then(|iface| {
        iface
            .items
            .iter_enumerated()
            .find(|(_, item)| item.kind == DefKind::Check && item.name == refinement.check)
            .map(|(index, _)| DefId::new(alias.module, index))
    }))
}

/// The constructors of the type `def`, in tag order; none for a type
/// without them.
fn ctors_of(input: &TypesInput<'_>, own: &ModuleInterface, def: DefId) -> Result<Vec<DefId>, Ice> {
    Ok(match &input.item(own, def)?.sig {
        ItemSig::Type(t) => match &t.kind {
            TypeDefKind::Adt { ctors } => ctors
                .iter()
                .map(|&index| DefId::new(def.module, index))
                .collect(),
            TypeDefKind::Builtin(_) | TypeDefKind::External => Vec::new(),
        },
        ItemSig::Fn(_)
        | ItemSig::Ctor(_)
        | ItemSig::Alias(_)
        | ItemSig::Const(_)
        | ItemSig::Interface(_)
        | ItemSig::InterfaceFn(_)
        | ItemSig::Test
        | ItemSig::Error => Vec::new(),
    })
}

/// Whether `def` is a type with constructors.
fn is_adt(input: &TypesInput<'_>, own: &ModuleInterface, def: DefId) -> bool {
    input.item(own, def).is_ok_and(
        |item| matches!(&item.sig, ItemSig::Type(t) if matches!(t.kind, TypeDefKind::Adt { .. })),
    )
}

/// The shape of `ty`. `params` says whether a type parameter is a leaf,
/// inside an alias's definition, or nothing to check. `stack` holds the
/// aliases of this module being expanded, which stops a cycle, reported
/// elsewhere (E0070).
fn walk(
    input: &TypesInput<'_>,
    ty: Type<'_>,
    paths: &FxHashMap<NodeId, Res>,
    params: bool,
    stack: &mut Vec<DefIndex>,
) -> Result<Option<Refine>, Ice> {
    match ty {
        Type::Path(path_ty) => {
            let mut args = Vec::new();
            if let Some(list) = path_ty.type_args() {
                for arg in list.types() {
                    args.push(walk(input, arg, paths, params, stack)?);
                }
            }
            let Some(path) = path_ty.path() else {
                return Ok(None);
            };
            let Some(res) = paths.get(&path.syntax().id()).copied() else {
                return Ok(None);
            };
            match res {
                Res::TyParam(p) => Ok(params.then_some(Refine::Param(p))),
                Res::Def(def) => named(input, def, args, stack),
                Res::SelfTy | Res::Local(_) | Res::Module(_) | Res::Err => Ok(None),
            }
        }
        Type::Tuple(tuple) => {
            let mut elems = Vec::new();
            for elem in tuple.elements() {
                elems.push(walk(input, elem, paths, params, stack)?);
            }
            Ok(Refine::tuple(elems))
        }
        // A function type's refined aliases are checked by a wrapper, and a
        // `dyn` value's by the calls through it (D-2525, D-2526).
        Type::Fn(_) | Type::Dyn(_) => Ok(None),
    }
}

/// The shape of the item `def` named with type arguments of shapes
/// `args`.
fn named(
    input: &TypesInput<'_>,
    def: DefId,
    args: Vec<Option<Refine>>,
    stack: &mut Vec<DefIndex>,
) -> Result<Option<Refine>, Ice> {
    if def == builtin::LIST {
        return Ok(Refine::list(args.into_iter().next().flatten()));
    }
    if def == builtin::SET {
        return Ok(Refine::set(args.into_iter().next().flatten()));
    }
    if def == builtin::MAP {
        let mut args = args.into_iter();
        let key = args.next().flatten();
        return Ok(Refine::map(key, args.next().flatten()));
    }
    if def.module == input.module {
        let Some(item) = input.resolved.item(def.index) else {
            return Ok(None);
        };
        let node = input.tree.node(item.node).and_then(Item::cast);
        return Ok(match (item.kind, node) {
            (DefKind::Alias, Some(Item::Alias(decl))) => {
                if stack.contains(&def.index) {
                    return Ok(None);
                }
                stack.push(def.index);
                let inner = match decl.ty() {
                    Some(ty) => walk(input, ty, &input.resolved.sig_paths, true, stack)?,
                    None => None,
                };
                stack.pop();
                let inner = inner.and_then(|shape| shape.subst(&args));
                if decl.refinement().is_some() {
                    Some(Refine::check(def, inner))
                } else {
                    inner
                }
            }
            (DefKind::Type, Some(Item::Type(decl))) if decl.body().is_some() => {
                Refine::named(def, args)
            }
            _ => None,
        });
    }
    let Some(IfaceItem { sig, .. }) = input.deps.item(def) else {
        return Ok(None);
    };
    Ok(match sig {
        ItemSig::Alias(alias) => {
            let inner = alias.shape.as_ref().and_then(|shape| shape.subst(&args));
            if alias.refinement.is_some() {
                Some(Refine::check(def, inner))
            } else {
                inner
            }
        }
        ItemSig::Type(t) => match t.kind {
            TypeDefKind::Adt { .. } => Refine::named(def, args),
            TypeDefKind::Builtin(_) | TypeDefKind::External => None,
        },
        ItemSig::Fn(_)
        | ItemSig::Ctor(_)
        | ItemSig::Const(_)
        | ItemSig::Interface(_)
        | ItemSig::InterfaceFn(_)
        | ItemSig::Test
        | ItemSig::Error => None,
    })
}
