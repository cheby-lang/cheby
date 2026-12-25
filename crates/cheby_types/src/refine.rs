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
    TypeDefKind, WalkPlan, builtin,
};
use cheby_resolve::Res;
use cheby_syntax::NodeId;
use cheby_syntax::ast::{AstNode, FnDecl, Item, Param, RetType, Type};
use rustc_hash::FxHashMap;

use crate::TypesInput;

/// The checks that a value crossing the written type `ty` gets, and the
/// function types in it whose values are wrapped (D-2819), with its paths
/// resolved in `paths`. `None` when it names no refined alias.
pub(crate) fn shape_of(
    input: &TypesInput<'_>,
    ty: Type<'_>,
    paths: &FxHashMap<NodeId, Res>,
) -> Result<Option<Refine>, Ice> {
    walk(input, ty, paths, false, &mut Vec::new())
}

/// Whether lowering makes the body of the function `decl`, were it an
/// `@external` one, because of its signature: to check or wrap its result,
/// whose type names a refined alias (D-2769), or to wrap a function value
/// among its arguments (D-2899).
pub(crate) fn external_is_checked(input: &TypesInput<'_>, decl: FnDecl<'_>) -> Result<bool, Ice> {
    let paths = &input.resolved.sig_paths;
    if let Some(ty) = decl.ret_type().and_then(RetType::ty)
        && shape_of(input, ty, paths)?.is_some()
    {
        return Ok(true);
    }
    for ty in decl.params().filter_map(Param::ty) {
        if shape_of(input, ty, paths)?.is_some_and(|shape| shape.wraps_functions()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The shape of the definition of this module's alias `decl`, with its
/// type parameters as [`Refine::Param`] leaves and without the alias's
/// own condition, for its interface (D-2718). `None` when a use of the
/// alias could not check or wrap anything inside the value.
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
/// follows from a place that checks `shape`. The walk's plan names them,
/// a type that grows through polymorphic recursion included (D-2768).
pub(crate) fn reaches(
    input: &TypesInput<'_>,
    own: &ModuleInterface,
    shape: &Refine,
) -> Result<(Vec<DefId>, Vec<DefId>), Ice> {
    let is_adt = |d: DefId| is_adt(input, own, d);
    let mut ctors = |def: DefId| -> Result<Vec<(DefId, Vec<cheby_iface::Ty>)>, Ice> {
        let mut out = Vec::new();
        for ctor in ctors_of(input, own, def)? {
            let tys = match &input.item(own, ctor)?.sig {
                ItemSig::Ctor(sig) => match &sig.fields {
                    CtorFields::Unit => Vec::new(),
                    CtorFields::Positional(tys) => tys.to_vec(),
                    CtorFields::Named(fields) => fields.iter().map(|&(_, t)| t).collect(),
                },
                ItemSig::Fn(_)
                | ItemSig::Type(_)
                | ItemSig::Alias(_)
                | ItemSig::Const(_)
                | ItemSig::Interface(_)
                | ItemSig::InterfaceFn(_)
                | ItemSig::Test
                | ItemSig::Error => Vec::new(),
            };
            out.push((ctor, tys));
        }
        Ok(out)
    };
    // What the place itself walks, then what each wrapper's parameters
    // walk, the wrappers of their own function values included (D-2819).
    let mut roots = Vec::new();
    check_roots(shape, &mut roots);
    let mut out = Vec::new();
    let mut read = Vec::new();
    for root in &roots {
        let (plan, _) = WalkPlan::build(root, &input.globals.types, &mut ctors, &is_adt)?;
        for alias in plan.aliases() {
            if let Some(check) = alias_check(input, own, alias)?
                && !out.contains(&check)
            {
                out.push(check);
            }
        }
        for ctor in plan.ctors() {
            if !read.contains(&ctor) {
                read.push(ctor);
            }
        }
    }
    // The constructors whose values a wrapping builds again (D-2823).
    if let Some(wrap) = shape.wrap_part() {
        for def in rebuilt_types(input, own, &wrap)? {
            for ctor in ctors_of(input, own, def)? {
                if !read.contains(&ctor) {
                    read.push(ctor);
                }
            }
        }
    }
    Ok((out, read))
}

/// The parts of `shape` that a walk checks: the place's own, then the
/// parameters of each function type in it, which the wrapper checks
/// (D-2819), in the order of [`Refine::walk`].
fn check_roots(shape: &Refine, out: &mut Vec<Refine>) {
    if let Some(part) = shape.check_part()
        && !out.contains(&part)
    {
        out.push(part);
    }
    shape.walk(&mut |inner| {
        if let Refine::Fn(params) = inner {
            for param in params.iter().flatten() {
                if let Some(part) = param.check_part()
                    && !out.contains(&part)
                {
                    out.push(part);
                }
            }
        }
    });
}

/// The named types whose values the wrapping of `wrap`, a shape without
/// [`Refine::Param`] leaves, builds again, through the fields that hold
/// function values (D-2823): the types it names, and those that their
/// fields name with the type arguments put in, each once.
pub(crate) fn rebuilt_types(
    input: &TypesInput<'_>,
    own: &ModuleInterface,
    wrap: &Refine,
) -> Result<Vec<DefId>, Ice> {
    let types = &input.globals.types;
    let is_adt = |d: DefId| is_adt(input, own, d);
    let mut seen: Vec<Refine> = Vec::new();
    let mut out: Vec<DefId> = Vec::new();
    let mut queue = vec![wrap.clone()];
    while let Some(shape) = queue.pop() {
        if seen.contains(&shape) || seen.len() >= cheby_iface::REBUILD_SHAPES {
            continue;
        }
        let mut named = Vec::new();
        shape.walk(&mut |part| {
            if let Refine::Named { def, args } = part {
                named.push((*def, args.clone()));
            }
        });
        seen.push(shape);
        for (def, args) in named {
            if !out.contains(&def) {
                out.push(def);
            }
            for ctor in ctors_of(input, own, def)? {
                let tys = match &input.item(own, ctor)?.sig {
                    ItemSig::Ctor(sig) => match &sig.fields {
                        CtorFields::Unit => Vec::new(),
                        CtorFields::Positional(tys) => tys.to_vec(),
                        CtorFields::Named(fields) => fields.iter().map(|&(_, t)| t).collect(),
                    },
                    ItemSig::Fn(_)
                    | ItemSig::Type(_)
                    | ItemSig::Alias(_)
                    | ItemSig::Const(_)
                    | ItemSig::Interface(_)
                    | ItemSig::InterfaceFn(_)
                    | ItemSig::Test
                    | ItemSig::Error => Vec::new(),
                };
                for ty in tys {
                    if let Some(field) =
                        Refine::of_ty(types, ty, &args, &is_adt).and_then(|s| s.wrap_part())
                    {
                        queue.push(field);
                    }
                }
            }
        }
    }
    Ok(out)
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
    params_are_leaves: bool,
    stack: &mut Vec<DefIndex>,
) -> Result<Option<Refine>, Ice> {
    let params = params_are_leaves;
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
        // A function type's refined aliases are checked by a wrapper
        // (D-2525, D-2819).
        Type::Fn(f) => {
            let mut params = Vec::new();
            if let Some(list) = f.param_types() {
                for param in list.types() {
                    params.push(walk(input, param, paths, params_are_leaves, stack)?);
                }
            }
            Ok(Refine::fun(params))
        }
        // A `dyn` value's are checked by the calls through it (D-2526).
        Type::Dyn(_) => Ok(None),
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
