//! Dictionaries, interface calls, `dyn` calls, conversions to `dyn` and
//! type descriptors (D5, D-236, D-453, D-499, D-523, D-524).
//!
//! W3-A wrote the dictionary and descriptor parts, W4-A the `dyn` parts
//! ([`BodyCx::call_dyn`], [`BodyCx::dyn_coerce`] and `Dict::Dyn`).
//!
//! Shapes (D-524, plan §5.4):
//!
//! - A dictionary for interface `I` and type `T` is `Dict { fns, embedded
//!   }` (layout id 9): field 0 is `T`'s descriptor, then one closure per
//!   function of `cheby_iface::interface_fns(I)` (embedded interfaces'
//!   functions first, D-524), then the dictionaries of the interfaces `I`
//!   embeds directly, in written order. A satisfying function without
//!   dictionaries is its static function value (`cb$fnval$…`); one with
//!   dictionaries (conditional conformance, D-064) is a closure of its
//!   value shim holding them, as for a function value (D-453).
//! - A built-in tuple dictionary (D-167) has the same shape; each function
//!   is a closure of the [`FnKey::TupleDictFn`] code holding the element
//!   dictionaries ([`tuple_fn`]).
//! - A type with no type arguments is described by its nominal descriptor
//!   itself (`DescNominal`, layout 12): `cheby_rt_desc_<name>` for a
//!   builtin type, `cb$desc$<module path>$$<Type>` for a user type. Any
//!   other type is a `Desc { args }` (layout 11): the nominal descriptor,
//!   then the descriptors of its arguments (a tuple's elements; a function
//!   type's parameters, then its result; D-581).
//! - A dictionary or descriptor that needs no dictionary of the enclosing
//!   item is a static object of the unit ([`statics`]), named from paths
//!   and printed types (D-523); any other is built with `Alloc` where it
//!   is needed. A type parameter's descriptor is field 0 of the dictionary
//!   of its first bound (D-499).
//! - `Dict::Param` is one of the item's leading dictionary parameters, in
//!   (type parameter, bound) order; a closure that needs one captures it
//!   ([`BodyCx::dict_params_used`]). `Dict::Embedded` of a parameter's
//!   dictionary loads the embedded dictionary's field; of a known type it
//!   is that type's dictionary for the embedded interface.
//! - An interface call loads the function's closure from the dictionary
//!   and calls it with uniform arguments (`Callee::Indirect`, D-453), as a
//!   tail call in tail position (D-015).
//! - A `dyn I` value is `Dyn` (layout 10): the dictionary of `I` for the
//!   value's type, then the value as a uniform word (D-524). A
//!   conversion allocates one ([`BodyCx::dyn_coerce`]); a `dyn J` value
//!   converted to `dyn I` for an `I` that `J` embeds takes the embedded
//!   dictionary and keeps the value, and converted to `dyn` of an empty
//!   interface keeps its descriptor (D-502). A call on a `dyn` value
//!   ([`BodyCx::call_dyn`]) loads the closure from the value's dictionary
//!   and passes the value inside as `Self` (D-117).
//! - The type `dyn J` has the nominal descriptor
//!   `cb$desc$<module path of J>$$dyn$<J>`. Where a `dyn J` value
//!   satisfies a bound (`Dict::Dyn`), its dictionary is a static
//!   forwarding dictionary per interface and `J`, whose closures run the
//!   [`FnKey::DynForward`] code ([`forward`]): unwrap the receiver and
//!   call through the dictionary it carries.

mod checked;
#[cfg(test)]
mod checked_tests;
#[cfg(test)]
mod dyn_tests;
mod forward;
mod statics;
#[cfg(test)]
mod tests;
mod tuple;

use std::collections::BTreeSet;

use cheby_diag::Span;
use cheby_iface::{
    DefId, Generics, Ice, ItemSig, ParamIdx, Ty, TyKind, declared_interface_fns, interface_fns,
};
use cheby_types::thir::{Callee, Dict, DictFn, ExprId, ExprKind, InterpPart, OpImpl};

pub(super) use checked::iface_entry;
use checked::{declaring, dicts_proved, dicts_reach_foreign, pair_proved, reaches_foreign};
pub(super) use forward::dyn_forward;
pub(super) use statics::{Statics, unit_module};
pub(super) use tuple::tuple_fn;

use crate::ir::{
    BuiltinDesc, Callee as MirCallee, Const, FnKey, LayoutRef, Local, Operand, Rvalue, Terminator,
};
use crate::lower::LowerCx;
use crate::lower::body::BodyCx;
use crate::lower::closure::uses;
use crate::lower::contract::package_fn;
use crate::repr::Repr;

/// The dictionary shape of an interface (D-524, D-2863).
pub(super) struct IfaceShape {
    /// `interface_fns` order.
    pub(super) fns: Vec<DefId>,
    /// The checks of each function's contract, in the order of `fns`
    /// (D-2861).
    pub(super) checks: Vec<FnChecks>,
    /// The functions with a check or a wrapping of their result, by their place in
    /// `fns`: each has a second entry, which tail calls use (D-2552).
    pub(super) tails: Vec<usize>,
    /// The interfaces it embeds directly, in written order.
    pub(super) embeds: Vec<DefId>,
    /// What [`Self::checked`] says.
    checked: bool,
}

/// The checks of an interface function's contract (D-2861): the
/// `<Interface>$<fn>$requires` and `<Interface>$<fn>$ensures` items, and
/// those that wrap the function values of its parameters and of its result
/// (D-2903).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct FnChecks {
    pub(super) requires: Option<DefId>,
    pub(super) ensures: Option<DefId>,
    /// The parameters to wrap, each with its `<Interface>$<fn>$wrap<i>`.
    pub(super) wraps: Vec<(u32, DefId)>,
    pub(super) result_wrap: Option<DefId>,
}

impl FnChecks {
    /// The checks of the interface function `f`.
    pub(super) fn of(cx: &LowerCx<'_>, f: DefId) -> Result<Self, Ice> {
        let ItemSig::InterfaceFn(sig) = &cx.defs.item(f)?.sig else {
            return Err(Ice::new(format!("{f:?} is not an interface function")));
        };
        let Some(contract) = &sig.contract else {
            return Ok(Self::default());
        };
        let named = |name: Option<cheby_iface::Name>| -> Result<Option<DefId>, Ice> {
            let Some(name) = name else { return Ok(None) };
            let iface = cx
                .defs
                .interface(f.module)
                .ok_or_else(|| Ice::new("an interface's check in a module without an interface"))?;
            iface
                .items
                .iter_enumerated()
                .find(|(_, item)| item.kind == cheby_iface::DefKind::Check && item.name == name)
                .map(|(index, _)| Some(DefId::new(f.module, index)))
                .ok_or_else(|| Ice::new("an interface function's check missing from its module"))
        };
        let mut wraps = Vec::with_capacity(contract.wraps.len());
        for &(param, name) in &contract.wraps {
            wraps.extend(named(Some(name))?.map(|wrap| (param, wrap)));
        }
        Ok(Self {
            requires: named(contract.check)?,
            ensures: named(contract.ensures_check)?,
            wraps,
            result_wrap: named(contract.result_wrap)?,
        })
    }

    /// Whether the function has a check, or wraps a value.
    pub(super) fn any(&self) -> bool {
        self.requires.is_some() || !self.wraps.is_empty() || self.of_result()
    }

    /// Whether the entry wraps a function value, which no proof makes
    /// needless (D-2904).
    const fn wraps_any(&self) -> bool {
        !self.wraps.is_empty() || self.result_wrap.is_some()
    }

    /// Whether the entry works on the function's result, so tail calls have
    /// an entry of their own, which does not (D-2552).
    pub(super) const fn of_result(&self) -> bool {
        self.ensures.is_some() || self.result_wrap.is_some()
    }
}

impl IfaceShape {
    /// The shape of `iface`.
    pub(super) fn of(cx: &LowerCx<'_>, iface: DefId) -> Result<Self, Ice> {
        let item = cx.defs.item(iface)?;
        let ItemSig::Interface(def) = &item.sig else {
            return Err(Ice::new(format!("{iface:?} is not an interface")));
        };
        let fns = interface_fns(iface, &|d| cx.defs.item(d).ok())?;
        let mut checks = Vec::with_capacity(fns.len());
        let mut tails = Vec::new();
        for (n, &f) in fns.iter().enumerate() {
            let c = FnChecks::of(cx, f)?;
            if c.of_result() {
                tails.push(n);
            }
            checks.push(c);
        }
        // A function of an embedded interface whose name another one required
        // first is only in the package of its own (D-3009).
        let mut checked = false;
        for f in declared_interface_fns(iface, &|d| cx.defs.item(d).ok())? {
            checked = checked || FnChecks::of(cx, f)?.any();
        }
        Ok(Self {
            fns,
            checks,
            tails,
            checked,
            embeds: def.embeds.to_vec(),
        })
    }

    /// Whether a function of the interface, an embedded one's included,
    /// has a check, so a package of it for a type is two: the type's
    /// functions, and the entries that check them (D-2863).
    pub(super) const fn checked(&self) -> bool {
        self.checked
    }

    /// Whether the pair of `iface`, whose shape this is, and the type `ty` with
    /// the functions `fns` is proved ([`pair_proved`]). A package of it checks
    /// the `requires` clauses, which are the callers', and nothing else
    /// (D-2992).
    pub(super) fn proved(
        &self,
        cx: &LowerCx<'_>,
        iface: DefId,
        ty: Ty,
        fns: &[DictFn],
    ) -> Result<bool, Ice> {
        Ok(!self.checks.iter().any(FnChecks::wraps_any) && pair_proved(cx, iface, ty, fns)?)
    }

    /// The entry that a package holds for the function `n` of the interface:
    /// `None` for the type's function itself, else whether it is one that
    /// leaves the result alone. That of a `proved` pair is, so it serves tail
    /// calls too (D-2992).
    pub(super) fn entry(&self, n: usize, proved: bool) -> Option<bool> {
        let checks = self.checks.get(n)?;
        if proved {
            checks.requires.is_some().then_some(checks.of_result())
        } else {
            checks.any().then_some(false)
        }
    }

    /// `Dict { fns, embedded }`, where the entries of tail calls follow
    /// the functions (D-2863).
    pub(super) fn layout(&self) -> Result<LayoutRef, Ice> {
        Ok(LayoutRef::Dict {
            fns: count(self.fns.len().saturating_add(self.tails.len()))?,
            embedded: count(self.embeds.len())?,
        })
    }

    /// The place in `fns` of `iface_fn`: by identity, or by name for a
    /// function of an embedded interface whose name another embedded
    /// interface required first (§8.3, D-524).
    pub(super) fn fn_index(&self, cx: &LowerCx<'_>, iface_fn: DefId) -> Result<usize, Ice> {
        if let Some(n) = self.fns.iter().position(|&f| f == iface_fn) {
            return Ok(n);
        }
        let name = cx.defs.item(iface_fn)?.name;
        for (n, &f) in self.fns.iter().enumerate() {
            if cx.defs.item(f)?.name == name {
                return Ok(n);
            }
        }
        Err(Ice::new(format!(
            "{iface_fn:?} is not a function of the dictionary"
        )))
    }

    /// The field holding the closure of `iface_fn`.
    pub(super) fn fn_field(&self, cx: &LowerCx<'_>, iface_fn: DefId) -> Result<u32, Ice> {
        count(self.fn_index(cx, iface_fn)?.saturating_add(1))
    }

    /// The field holding the entry of tail calls of `iface_fn`, when it
    /// has a check of its result (D-2552, D-2863).
    pub(super) fn tail_field(&self, cx: &LowerCx<'_>, iface_fn: DefId) -> Result<Option<u32>, Ice> {
        let n = self.fn_index(cx, iface_fn)?;
        match self.tails.iter().position(|&t| t == n) {
            Some(k) => count(self.fns.len().saturating_add(k).saturating_add(1)).map(Some),
            None => Ok(None),
        }
    }

    /// The field of a call of `iface_fn`: the entry of tail calls for a
    /// tail call, when the function has one, else its closure.
    pub(super) fn call_field(
        &self,
        cx: &LowerCx<'_>,
        iface_fn: DefId,
        tail: bool,
    ) -> Result<u32, Ice> {
        if tail && let Some(field) = self.tail_field(cx, iface_fn)? {
            return Ok(field);
        }
        self.fn_field(cx, iface_fn)
    }

    /// The field holding the dictionary of the `k`th embedded interface.
    pub(super) fn embed_field(&self, k: usize) -> Result<u32, Ice> {
        count(
            self.fns
                .len()
                .saturating_add(self.tails.len())
                .saturating_add(k)
                .saturating_add(1),
        )
    }
}

/// A field count or index as a `u32`.
pub(super) fn count(n: usize) -> Result<u32, Ice> {
    u32::try_from(n).map_err(|_| Ice::new("a dictionary or descriptor too large"))
}

/// The interface of `dict`; `generics` are the enclosing item's.
pub(super) fn dict_iface(dict: &Dict, generics: Option<&Generics>) -> Result<DefId, Ice> {
    match dict {
        Dict::Impl { iface, .. }
        | Dict::Embedded { iface, .. }
        | Dict::Tuple { iface, .. }
        | Dict::Dyn { iface, .. } => Ok(*iface),
        Dict::Param { param, bound } => bound_iface(generics, *param, *bound),
    }
}

/// The interface of bound `bound` of the type parameter `param`.
fn bound_iface(generics: Option<&Generics>, param: ParamIdx, bound: u32) -> Result<DefId, Ice> {
    generics
        .and_then(|g| g.params.get(param))
        .and_then(|p| p.bounds.get(usize::try_from(bound).ok()?))
        .copied()
        .ok_or_else(|| Ice::new(format!("no bound {bound} of type parameter {param:?}")))
}

/// The position of the dictionary of bound `bound` of `param` among the
/// item's dictionary parameters: every bound of the earlier type
/// parameters, then the earlier bounds of `param` (D-453).
fn flat_index(generics: Option<&Generics>, param: ParamIdx, bound: u32) -> Result<usize, Ice> {
    let g = generics.ok_or_else(|| Ice::new("a dictionary parameter outside a generic item"))?;
    let mut n = 0_usize;
    for (p, gp) in g.params.iter_enumerated() {
        if p == param {
            let b = usize::try_from(bound).map_err(|_| Ice::new("a bound index too large"))?;
            if b >= gp.bounds.len() {
                break;
            }
            return Ok(n.saturating_add(b));
        }
        n = n.saturating_add(gp.bounds.len());
    }
    Err(Ice::new(format!(
        "no bound {bound} of type parameter {param:?}"
    )))
}

/// Calls `f` on every type parameter `ty` mentions, without recursion.
fn ty_params(cx: &LowerCx<'_>, ty: Ty, f: &mut dyn FnMut(ParamIdx)) {
    let mut stack = vec![ty];
    while let Some(t) = stack.pop() {
        match cx.defs.globals.types.kind(t) {
            TyKind::Param(p) => f(*p),
            TyKind::Named { args, .. } | TyKind::Dyn { args, .. } | TyKind::Tuple(args) => {
                stack.extend(args.iter().copied());
            }
            TyKind::Fn { params, ret } => {
                stack.extend(params.iter().copied());
                stack.push(*ret);
            }
            TyKind::Error | TyKind::Never => {}
        }
    }
}

/// Whether `ty` mentions no type parameter.
fn ty_closed(cx: &LowerCx<'_>, ty: Ty) -> bool {
    let mut closed = true;
    ty_params(cx, ty, &mut |_| closed = false);
    closed
}

/// Whether `dict` needs no dictionary of the enclosing item, so it is a
/// static object (D-524).
pub(super) fn dict_closed(cx: &LowerCx<'_>, dict: &Dict) -> bool {
    match dict {
        Dict::Impl { ty, fns, .. } => {
            ty_closed(cx, *ty)
                && fns
                    .iter()
                    .all(|f| f.dicts.iter().all(|d| dict_closed(cx, d)))
        }
        Dict::Param { .. } => false,
        // A `dyn` type mentions no type parameter (D-499): its forwarding
        // dictionary is static.
        Dict::Dyn { .. } => true,
        Dict::Embedded { of, .. } => dict_closed(cx, of),
        Dict::Tuple { ty, elems, .. } => {
            ty_closed(cx, *ty) && elems.iter().all(|d| dict_closed(cx, d))
        }
    }
}

/// The satisfying functions of `to`, an interface that `from` embeds
/// (transitively), taken from `fns`, the functions of a dictionary of
/// `from`: each of `to`'s functions by name (§8.3, D-524).
pub(super) fn project(
    cx: &LowerCx<'_>,
    from: DefId,
    fns: &[DictFn],
    to: DefId,
) -> Result<Vec<DictFn>, Ice> {
    let from_fns = interface_fns(from, &|d| cx.defs.item(d).ok())?;
    if from_fns.len() != fns.len() {
        return Err(Ice::new(format!(
            "a dictionary of {from:?} with {} functions for {}",
            fns.len(),
            from_fns.len()
        )));
    }
    let mut out = Vec::new();
    for f in interface_fns(to, &|d| cx.defs.item(d).ok())? {
        let name = cx.defs.item(f)?.name;
        let mut found = None;
        for (n, &g) in from_fns.iter().enumerate() {
            if cx.defs.item(g)?.name == name {
                found = fns.get(n);
                break;
            }
        }
        out.push(
            found
                .ok_or_else(|| Ice::new(format!("{to:?} is not embedded in {from:?}")))?
                .clone(),
        );
    }
    Ok(out)
}

/// `dict` with every `Embedded` of a known type's dictionary replaced by
/// that type's dictionary of the embedded interface. What is left of
/// `Embedded` reaches into a dictionary parameter's (or a tuple's).
pub(super) fn normalize(cx: &LowerCx<'_>, dict: &Dict) -> Result<Dict, Ice> {
    let Dict::Embedded { of, iface } = dict else {
        return Ok(dict.clone());
    };
    match normalize(cx, of)? {
        // A `dyn J` value satisfies every interface `J` embeds the same
        // way (§8.6).
        Dict::Dyn { ty, .. } => Ok(Dict::Dyn { iface: *iface, ty }),
        Dict::Impl {
            iface: from,
            ty,
            fns,
        } => Ok(Dict::Impl {
            iface: *iface,
            ty,
            fns: project(cx, from, &fns, *iface)?.into(),
        }),
        other @ (Dict::Param { .. } | Dict::Embedded { .. } | Dict::Tuple { .. }) => {
            Ok(Dict::Embedded {
                of: Box::new(other),
                iface: *iface,
            })
        }
    }
}

/// The fields to load, in order, to reach the dictionary of `to` from a
/// dictionary of `from`: depth first through the embedded interfaces in
/// written order. `None` if `from` does not embed `to`.
fn embed_path(
    cx: &LowerCx<'_>,
    from: DefId,
    to: DefId,
) -> Result<Option<Vec<(LayoutRef, u32)>>, Ice> {
    if from == to {
        return Ok(Some(Vec::new()));
    }
    let shape = IfaceShape::of(cx, from)?;
    for (k, &j) in shape.embeds.iter().enumerate() {
        if let Some(mut rest) = embed_path(cx, j, to)? {
            rest.insert(0, (shape.layout()?, shape.embed_field(k)?));
            return Ok(Some(rest));
        }
    }
    Ok(None)
}

/// The fields to load, in order, from a dictionary of `iface` to the
/// closure of its function `iface_fn`, with `tail` to the entry of tail
/// calls where there is one. A function whose name another embedded interface
/// required first has its own checks, so its closure is that of its own
/// interface's dictionary, which the dictionary embeds (D-3009).
fn call_path(
    cx: &LowerCx<'_>,
    iface: DefId,
    iface_fn: DefId,
    tail: bool,
) -> Result<Vec<(LayoutRef, u32)>, Ice> {
    let shape = IfaceShape::of(cx, iface)?;
    if shape.fns.contains(&iface_fn) {
        return Ok(vec![(
            shape.layout()?,
            shape.call_field(cx, iface_fn, tail)?,
        )]);
    }
    let own = declaring(cx, iface_fn)?;
    let mut path = embed_path(cx, iface, own)?
        .ok_or_else(|| Ice::new(format!("{own:?} is not embedded in {iface:?}")))?;
    let shape = IfaceShape::of(cx, own)?;
    path.push((shape.layout()?, shape.call_field(cx, iface_fn, tail)?));
    Ok(path)
}

/// The dictionaries a callee holds.
fn callee_dicts(c: &Callee) -> Vec<&Dict> {
    match c {
        Callee::Fn { dicts, .. } => dicts.iter().collect(),
        Callee::Iface { dict, .. } => vec![dict],
        Callee::Ctor { .. } | Callee::Dyn { .. } | Callee::Value(_) | _ => Vec::new(),
    }
}

/// The dictionaries an expression holds directly.
fn expr_dicts(kind: &ExprKind) -> Vec<&Dict> {
    let callee = callee_dicts;
    match kind {
        ExprKind::Call { callee: c, .. }
        | ExprKind::Binary {
            imp: OpImpl::Call(c),
            ..
        }
        | ExprKind::Neg {
            imp: OpImpl::Call(c),
            ..
        } => callee(c),
        ExprKind::FnRef { dicts, .. } => dicts.iter().collect(),
        ExprKind::DynCoerce { dict, .. } => vec![dict],
        ExprKind::Interpolate { parts } => parts
            .iter()
            .flat_map(|p| match p {
                InterpPart::Value { show: Some(c), .. } => callee(c),
                InterpPart::Text(_) | InterpPart::Value { .. } => Vec::new(),
            })
            .collect(),
        ExprKind::Lit(_)
        | ExprKind::Local(_)
        | ExprKind::Ctor { .. }
        | ExprKind::Block { .. }
        | ExprKind::ConstRef { .. }
        | ExprKind::Closure { .. }
        | ExprKind::LocalFn { .. }
        | ExprKind::SelfRef { .. }
        | ExprKind::Case { .. }
        | ExprKind::Field { .. }
        | ExprKind::Record { .. }
        | ExprKind::RecordUpdate { .. }
        | ExprKind::Tuple(_)
        | ExprKind::List { .. }
        | ExprKind::Binary { .. }
        | ExprKind::Not(_)
        | ExprKind::Neg { .. }
        | ExprKind::Panic { .. }
        | ExprKind::CallSite(_)
        | ExprKind::Error
        | _ => Vec::new(),
    }
}

impl BodyCx<'_, '_> {
    /// The dictionary object for `dict`, used by the call at `span`, as
    /// an owned uniform word: a static object when it needs no
    /// dictionary of the enclosing item, built here otherwise.
    pub(super) fn dict(&mut self, dict: &Dict, _span: Span) -> Result<Option<Operand>, Ice> {
        self.dict_op(dict).map(Some)
    }

    /// [`BodyCx::dict`] without the `dyn` check.
    fn dict_op(&mut self, dict: &Dict) -> Result<Operand, Ice> {
        if dict_closed(self.cx, dict) {
            let module = unit_module(self.cx)?;
            let c = self.statics(&module).dict(dict)?;
            return Ok(Operand::Const(c));
        }
        match normalize(self.cx, dict)? {
            Dict::Param { param, bound } => self.dict_param(param, bound).map(Operand::Local),
            Dict::Impl { iface, ty, fns } => self.build_impl(iface, ty, &fns),
            Dict::Tuple { iface, ty, elems } => self.build_tuple(iface, ty, &elems),
            Dict::Embedded { of, iface } => {
                let from = dict_iface(&of, self.generics)?;
                let path = embed_path(self.cx, from, iface)?
                    .ok_or_else(|| Ice::new(format!("{iface:?} is not embedded in {from:?}")))?;
                let base = self.dict_op(&of)?;
                let mut cur = self.dict_local(base)?;
                for (layout, field) in path {
                    cur = self.define(
                        Repr::Value,
                        Rvalue::Field {
                            base: cur,
                            layout,
                            field,
                        },
                    )?;
                }
                Ok(Operand::Local(cur))
            }
            Dict::Dyn { .. } => Err(Ice::new("a `dyn` dictionary that is not static")),
        }
    }

    /// The static-object builder for this unit, whose dictionaries and
    /// applied descriptors carry `module` in their symbols.
    fn statics<'s>(&'s mut self, module: &'s str) -> Statics<'s, 's> {
        Statics {
            cx: self.cx,
            pending: &mut *self.pending,
            module,
        }
    }

    /// `op` in a local of its own (a constant is moved into one).
    fn dict_local(&mut self, op: Operand) -> Result<Local, Ice> {
        match op {
            Operand::Local(l) => Ok(l),
            op @ Operand::Const(_) => self.define(Repr::Value, Rvalue::Use(op)),
        }
    }

    /// The dictionary parameter of bound `bound` of `param`.
    fn dict_param(&mut self, param: ParamIdx, bound: u32) -> Result<Local, Ice> {
        let n = flat_index(self.generics, param, bound)?;
        self.dict_param_at(n)
    }

    /// The `n`th dictionary parameter of the enclosing item (D-453).
    pub(super) fn dict_param_at(&self, n: usize) -> Result<Local, Ice> {
        self.dict_params
            .get(n)
            .copied()
            .flatten()
            .ok_or_else(|| Ice::new(format!("dictionary parameter {n} is not available here")))
    }

    /// The dictionary parameters of the enclosing item that the closure
    /// or local function with body `body` needs, by index, sorted: those
    /// its dictionaries name, and the first bound of every type parameter
    /// whose descriptor they need (D-499).
    pub(super) fn dict_params_used(&self, body: ExprId) -> Result<Vec<usize>, Ice> {
        let mut used = BTreeSet::new();
        for id in uses(self.body, &self.contracts, body)?.exprs {
            let e = self
                .body
                .expr(id)
                .ok_or_else(|| Ice::new(format!("no THIR expression {id:?}")))?;
            for d in expr_dicts(&e.kind) {
                self.dict_uses(d, &mut used)?;
            }
        }
        Ok(used.into_iter().collect())
    }

    /// The dictionary parameters of the enclosing item that a call of
    /// `callee` needs, by index, sorted: for an interpolated value's
    /// `show`, whose dictionaries are the part's, not its expression's, when
    /// a continuation carries the rest of the string (D-780).
    pub(super) fn callee_dict_params(&self, callee: &Callee) -> Result<Vec<usize>, Ice> {
        let mut used = BTreeSet::new();
        for d in callee_dicts(callee) {
            self.dict_uses(d, &mut used)?;
        }
        Ok(used.into_iter().collect())
    }

    /// Adds the dictionary parameters `dict` needs to `out`.
    fn dict_uses(&self, dict: &Dict, out: &mut BTreeSet<usize>) -> Result<(), Ice> {
        let mut stack = vec![dict];
        while let Some(d) = stack.pop() {
            let ty = match d {
                Dict::Param { param, bound } => {
                    out.insert(flat_index(self.generics, *param, *bound)?);
                    continue;
                }
                Dict::Impl { ty, fns, .. } => {
                    stack.extend(fns.iter().flat_map(|f| f.dicts.iter()));
                    *ty
                }
                Dict::Embedded { of, .. } => {
                    stack.push(of);
                    continue;
                }
                Dict::Tuple { ty, elems, .. } => {
                    stack.extend(elems.iter());
                    *ty
                }
                Dict::Dyn { ty, .. } => *ty,
            };
            let mut params = Vec::new();
            ty_params(self.cx, ty, &mut |p| params.push(p));
            for p in params {
                // A descriptor comes from the first bound (D-499); a
                // parameter without one never needs a descriptor (D-502).
                if let Ok(n) = flat_index(self.generics, p, 0) {
                    out.insert(n);
                }
            }
        }
        Ok(())
    }

    /// A package of `iface` for `ty` built at run time from `fns`: for an
    /// interface with contracts, the entries that check them, each holding
    /// the unchecked package of its function's interface (D-2576, D-2863).
    fn build_impl(&mut self, iface: DefId, ty: Ty, fns: &[DictFn]) -> Result<Operand, Ice> {
        let shape = IfaceShape::of(self.cx, iface)?;
        if !shape.checked() {
            return self.build_raw(iface, ty, fns, false);
        }
        let mut fields = Vec::with_capacity(
            shape
                .fns
                .len()
                .saturating_add(shape.tails.len())
                .saturating_add(shape.embeds.len())
                .saturating_add(1),
        );
        fields.push(self.desc(ty)?);
        let proved = shape.proved(self.cx, iface, ty, fns)?;
        let mut holds: Vec<(DefId, Operand, bool)> = Vec::new();
        for (n, &f) in shape.fns.iter().enumerate() {
            if let Some(tail) = shape.entry(n, proved) {
                fields.push(self.entry_closure(iface, ty, fns, f, tail, proved, &mut holds)?);
            } else {
                let fv = fns
                    .get(n)
                    .ok_or_else(|| Ice::new("a package without its function"))?;
                fields.push(self.package_value(fv, proved)?);
            }
        }
        for &n in &shape.tails {
            let field = if proved {
                fields.get(n.saturating_add(1)).cloned()
            } else {
                let f = shape.fns.get(n).copied();
                f.map(|f| self.entry_closure(iface, ty, fns, f, true, false, &mut holds))
                    .transpose()?
            };
            fields.push(field.ok_or_else(|| Ice::new("a tail entry without its function"))?);
        }
        for &j in &shape.embeds {
            let sub = Dict::Impl {
                iface: j,
                ty,
                fns: project(self.cx, iface, fns, j)?.into(),
            };
            fields.push(self.dict_op(&sub)?);
        }
        let layout = shape.layout()?;
        Ok(Operand::Local(
            self.define(Repr::Value, Rvalue::Alloc { layout, fields })?,
        ))
    }

    /// The value that a package holds of the type's function `f`: the function
    /// that checks its clauses (D-2952), or for a `proved` pair the function
    /// itself, whose clauses the interface's imply (D-2992).
    fn package_value(&mut self, f: &DictFn, proved: bool) -> Result<Operand, Ice> {
        let mut subs = Vec::with_capacity(f.dicts.len());
        for d in &f.dicts {
            subs.push(self.dict_op(d)?);
        }
        let def = if proved {
            f.def
        } else {
            package_fn(self.cx, f.def)?
        };
        self.fn_value(def, subs)
    }

    /// The closure of the entry of `f`, a function of `iface` with a
    /// check, in a package for `ty` of `fns`: its code, then the unchecked
    /// package of `f`'s interface, built once per package in `holds`
    /// (D-2863).
    #[expect(
        clippy::too_many_arguments,
        reason = "the parts of one package, passed on"
    )]
    fn entry_closure(
        &mut self,
        iface: DefId,
        ty: Ty,
        fns: &[DictFn],
        f: DefId,
        tail: bool,
        proved: bool,
        holds: &mut Vec<(DefId, Operand, bool)>,
    ) -> Result<Operand, Ice> {
        let decl = declaring(self.cx, f)?;
        let (held, omit) = if let Some((_, held, omit)) = holds.iter().find(|(d, _, _)| *d == decl)
        {
            (held.clone(), *omit)
        } else {
            let projected = project(self.cx, iface, fns, decl)?;
            let omit = reaches_foreign(self.cx, &projected)?;
            let sub = Dict::Impl {
                iface: decl,
                ty,
                fns: projected.clone().into(),
            };
            let held = if dict_closed(self.cx, &sub) {
                let module = unit_module(self.cx)?;
                let raw = self
                    .statics(&module)
                    .raw_dict(decl, ty, &projected, proved)?;
                Operand::Const(raw)
            } else {
                self.build_raw(decl, ty, &projected, proved)?
            };
            holds.push((decl, held.clone(), omit));
            (held, omit)
        };
        self.pending.request_iface_entry(f, tail, omit);
        Ok(Operand::Local(self.define(
            Repr::Value,
            Rvalue::Alloc {
                layout: LayoutRef::Closure(1),
                fields: vec![
                    Operand::Const(Const::Code(FnKey::IfaceEntry {
                        iface_fn: f,
                        tail,
                        omit,
                    })),
                    held,
                ],
            },
        )?))
    }

    /// The package of `iface` for `ty` that holds the functions `fns`
    /// unchecked, built at run time (D-2863): each entry of tail calls is
    /// its function. In that of a `proved` pair the functions do not check
    /// their own clauses either.
    fn build_raw(
        &mut self,
        iface: DefId,
        ty: Ty,
        fns: &[DictFn],
        proved: bool,
    ) -> Result<Operand, Ice> {
        let shape = IfaceShape::of(self.cx, iface)?;
        if shape.fns.len() != fns.len() {
            return Err(Ice::new(format!(
                "a dictionary of {iface:?} with {} functions for {}",
                fns.len(),
                shape.fns.len()
            )));
        }
        let mut fields = Vec::with_capacity(
            fns.len()
                .saturating_add(shape.embeds.len())
                .saturating_add(1),
        );
        fields.push(self.desc(ty)?);
        for f in fns {
            fields.push(self.package_value(f, proved)?);
        }
        for &n in &shape.tails {
            fields.push(
                fields
                    .get(n.saturating_add(1))
                    .cloned()
                    .ok_or_else(|| Ice::new("a tail entry without its function"))?,
            );
        }
        for &j in &shape.embeds {
            let projected = project(self.cx, iface, fns, j)?;
            let sub = Dict::Impl {
                iface: j,
                ty,
                fns: projected.clone().into(),
            };
            fields.push(if dict_closed(self.cx, &sub) {
                let module = unit_module(self.cx)?;
                let raw = self.statics(&module).raw_dict(j, ty, &projected, proved)?;
                Operand::Const(raw)
            } else {
                self.build_raw(j, ty, &projected, proved)?
            });
        }
        let layout = shape.layout()?;
        Ok(Operand::Local(
            self.define(Repr::Value, Rvalue::Alloc { layout, fields })?,
        ))
    }

    /// A built-in tuple dictionary of `iface` (`Show` or `Compare`) for
    /// the tuple type `ty`, built at run time from the element
    /// dictionaries `elems` (D-167): for an interface with contracts, the
    /// entries that check them around the unchecked package (D-2863), unless
    /// the elements' pairs are proved (D-3044).
    fn build_tuple(&mut self, iface: DefId, ty: Ty, elems: &[Dict]) -> Result<Operand, Ice> {
        let shape = IfaceShape::of(self.cx, iface)?;
        if !shape.embeds.is_empty() {
            return Err(Ice::new(format!(
                "a tuple dictionary of {iface:?}, which embeds other interfaces"
            )));
        }
        let arity = count(elems.len())?;
        let mut elem_ops = Vec::with_capacity(elems.len());
        for d in elems {
            elem_ops.push(self.dict_op(d)?);
        }
        let mut fields = Vec::with_capacity(
            shape
                .fns
                .len()
                .saturating_add(shape.tails.len())
                .saturating_add(1),
        );
        fields.push(self.desc(ty)?);
        for &f in &shape.fns {
            self.pending.request_tuple_fn(f, arity);
            let mut captures = Vec::with_capacity(elem_ops.len().saturating_add(1));
            captures.push(Operand::Const(Const::Code(FnKey::TupleDictFn {
                iface_fn: f,
                arity,
            })));
            captures.extend(elem_ops.iter().cloned());
            let closure = self.define(
                Repr::Value,
                Rvalue::Alloc {
                    layout: LayoutRef::Closure(arity),
                    fields: captures,
                },
            )?;
            fields.push(Operand::Local(closure));
        }
        for &n in &shape.tails {
            fields.push(
                fields
                    .get(n.saturating_add(1))
                    .cloned()
                    .ok_or_else(|| Ice::new("a tail entry without its function"))?,
            );
        }
        let layout = shape.layout()?;
        let raw = Operand::Local(self.define(
            Repr::Value,
            Rvalue::Alloc {
                layout,
                fields: fields.clone(),
            },
        )?);
        if !shape.checked() || dicts_proved(self.cx, iface, elems)? {
            return Ok(raw);
        }
        let omit = dicts_reach_foreign(self.cx, elems)?;
        let mut checked = Vec::with_capacity(fields.len());
        checked.push(self.desc(ty)?);
        let tails = shape.tails.iter().map(|&n| (n, true));
        for (n, tail) in (0..shape.fns.len()).map(|n| (n, false)).chain(tails) {
            let f = *shape
                .fns
                .get(n)
                .ok_or_else(|| Ice::new("an entry without its function"))?;
            if shape.checks.get(n).is_some_and(FnChecks::any) {
                self.pending.request_iface_entry(f, tail, omit);
                checked.push(Operand::Local(self.define(
                    Repr::Value,
                    Rvalue::Alloc {
                        layout: LayoutRef::Closure(1),
                        fields: vec![
                            Operand::Const(Const::Code(FnKey::IfaceEntry {
                                iface_fn: f,
                                tail,
                                omit,
                            })),
                            raw.clone(),
                        ],
                    },
                )?));
            } else {
                checked.push(
                    fields
                        .get(n.saturating_add(1))
                        .cloned()
                        .ok_or_else(|| Ice::new("a package without its function"))?,
                );
            }
        }
        Ok(Operand::Local(self.define(
            Repr::Value,
            Rvalue::Alloc {
                layout,
                fields: checked,
            },
        )?))
    }

    /// The descriptor of `ty` as an owned uniform word: static when `ty`
    /// mentions no type parameter, built here otherwise (D-236, D-524).
    pub(super) fn desc(&mut self, ty: Ty) -> Result<Operand, Ice> {
        if ty_closed(self.cx, ty) {
            let module = unit_module(self.cx)?;
            return self.statics(&module).desc(ty).map(Operand::Const);
        }
        let (head, args): (Const, Vec<Ty>) = match self.cx.defs.globals.types.kind(ty) {
            TyKind::Param(p) => {
                // The first bound's dictionary carries it (D-499).
                let iface = bound_iface(self.generics, *p, 0).map_err(|_| {
                    Ice::new(format!(
                        "the descriptor of type parameter {p:?}, which has no bound (D-502)"
                    ))
                })?;
                let layout = IfaceShape::of(self.cx, iface)?.layout()?;
                let dict = self.dict_param(*p, 0)?;
                let field = self.define(
                    Repr::Value,
                    Rvalue::Field {
                        base: dict,
                        layout,
                        field: 0,
                    },
                )?;
                return Ok(Operand::Local(field));
            }
            TyKind::Named { def, args } => {
                let module = unit_module(self.cx)?;
                let head = self.statics(&module).nominal(*def)?;
                (head, args.to_vec())
            }
            TyKind::Tuple(elems) => (Const::BuiltinDesc(BuiltinDesc::Tuple), elems.to_vec()),
            TyKind::Fn { params, ret } => {
                let mut args = params.to_vec();
                args.push(*ret);
                (Const::BuiltinDesc(BuiltinDesc::Fn), args)
            }
            other @ (TyKind::Error | TyKind::Never | TyKind::Dyn { .. }) => {
                return Err(Ice::new(format!("a descriptor of the type {other:?}")));
            }
        };
        let mut fields = Vec::with_capacity(args.len().saturating_add(1));
        fields.push(Operand::Const(head));
        for a in &args {
            fields.push(self.desc(*a)?);
        }
        let layout = LayoutRef::Desc {
            args: count(args.len())?,
        };
        Ok(Operand::Local(
            self.define(Repr::Value, Rvalue::Alloc { layout, fields })?,
        ))
    }

    /// The field of `dict`'s closure for `iface_fn`, read from the
    /// dictionary object `d`: its entry of tail calls for a tail call
    /// (D-2552, D-2863).
    fn iface_closure(
        &mut self,
        dict: &Dict,
        d: Operand,
        iface_fn: DefId,
        tail: bool,
    ) -> Result<Local, Ice> {
        let iface = dict_iface(dict, self.generics)?;
        let shape = IfaceShape::of(self.cx, iface)?;
        let field = shape.call_field(self.cx, iface_fn, self.tail_exit(tail))?;
        let base = self.dict_local(d)?;
        self.define(
            Repr::Value,
            Rvalue::Field {
                base,
                layout: shape.layout()?,
                field,
            },
        )
    }

    /// Calls the closure `f` with the uniform `args`: a tail call in tail
    /// position (D-015), else the result converted from its uniform word
    /// to `ret_ty`'s representation.
    fn call_closure(
        &mut self,
        f: Local,
        args: Vec<Operand>,
        ret_ty: Ty,
        tail: bool,
    ) -> Result<Option<Operand>, Ice> {
        let callee = MirCallee::Indirect(f);
        if self.tail_exit(tail) {
            self.terminate(Terminator::TailCall { callee, args })?;
            return Ok(None);
        }
        let result = self.define_result(Repr::Value, ret_ty, Rvalue::Call { callee, args })?;
        self.from_uniform(Operand::Local(result), ret_ty).map(Some)
    }

    /// A call of the interface function `iface_fn` through `dict` (D-173):
    /// the dictionary, then the arguments left to right (§5.15.1), each
    /// as a uniform word, then an indirect call of the function's
    /// closure (D-453).
    pub(super) fn call_iface(
        &mut self,
        iface_fn: DefId,
        dict: &Dict,
        args: &[ExprId],
        ret_ty: Ty,
        span: Span,
        tail: bool,
    ) -> Result<Option<Operand>, Ice> {
        let Some(d) = self.dict(dict, span)? else {
            return Ok(None);
        };
        let mut ops = Vec::with_capacity(args.len());
        for &arg in args {
            let Some(op) = self.expr(arg, false)? else {
                return Ok(None);
            };
            let ty = self.ty(arg)?;
            ops.push(self.to_uniform(op, ty)?);
        }
        let f = self.iface_closure(dict, d, iface_fn, tail)?;
        self.call_closure(f, ops, ret_ty, tail)
    }

    /// A call of the interface function `iface_fn` through `dict` on
    /// arguments already evaluated, each in the representation of its
    /// type (`repr_of(ty)`), giving a value of type `ret_ty`. Operators
    /// implemented by interface functions use it (`scalar.rs`): their
    /// operands are evaluated first, so a failed `assert` can print them
    /// (D-528).
    pub(super) fn call_iface_ops(
        &mut self,
        iface_fn: DefId,
        dict: &Dict,
        args: Vec<(Operand, Ty)>,
        ret_ty: Ty,
        span: Span,
        tail: bool,
    ) -> Result<Option<Operand>, Ice> {
        let Some(d) = self.dict(dict, span)? else {
            return Ok(None);
        };
        let mut ops = Vec::with_capacity(args.len());
        for (op, ty) in args {
            ops.push(self.to_uniform(op, ty)?);
        }
        let f = self.iface_closure(dict, d, iface_fn, tail)?;
        self.call_closure(f, ops, ret_ty, tail)
    }

    /// A call of the interface function `iface_fn` on the `dyn` value
    /// `args[0]` (D-117): the arguments left to right (§5.15.1), then the
    /// function's closure from the dictionary the value carries, called
    /// with the value inside in place of the receiver (D-524).
    pub(super) fn call_dyn(
        &mut self,
        iface_fn: DefId,
        args: &[ExprId],
        ret_ty: Ty,
        _span: Span,
        tail: bool,
    ) -> Result<Option<Operand>, Ice> {
        let (&receiver, _) = args
            .split_first()
            .ok_or_else(|| Ice::new("a `dyn` call without its receiver"))?;
        let dyn_iface = self.dyn_iface(self.ty(receiver)?)?;
        let mut ops = Vec::with_capacity(args.len());
        for &arg in args {
            let Some(op) = self.expr(arg, false)? else {
                return Ok(None);
            };
            let ty = self.ty(arg)?;
            ops.push(self.to_uniform(op, ty)?);
        }
        let mut ops = ops.into_iter();
        let Some(recv) = ops.next() else {
            return Err(Ice::new("a `dyn` call without its receiver"));
        };
        let recv = self.dict_local(recv)?;
        let (dict, inner) = self.dyn_parts(recv)?;
        let mut f = dict;
        for (layout, field) in call_path(self.cx, dyn_iface, iface_fn, self.tail_exit(tail))? {
            f = self.define(
                Repr::Value,
                Rvalue::Field {
                    base: f,
                    layout,
                    field,
                },
            )?;
        }
        let mut call_args = Vec::with_capacity(args.len());
        call_args.push(Operand::Local(inner));
        call_args.extend(ops);
        self.call_closure(f, call_args, ret_ty, tail)
    }

    /// The interface `J` of the type `dyn J`.
    fn dyn_iface(&self, ty: Ty) -> Result<DefId, Ice> {
        match self.cx.defs.globals.types.kind(ty) {
            TyKind::Dyn { iface, .. } => Ok(*iface),
            other @ (TyKind::Error
            | TyKind::Never
            | TyKind::Named { .. }
            | TyKind::Tuple(_)
            | TyKind::Fn { .. }
            | TyKind::Param(_)) => Err(Ice::new(format!("a `dyn` value of type {other:?}"))),
        }
    }

    /// The dictionary and the value inside the `dyn` value `v`, both
    /// borrowed from it (D-524).
    fn dyn_parts(&mut self, v: Local) -> Result<(Local, Local), Ice> {
        let dict = self.define(
            Repr::Value,
            Rvalue::Field {
                base: v,
                layout: LayoutRef::Dyn,
                field: 0,
            },
        )?;
        let inner = self.define(
            Repr::Value,
            Rvalue::Field {
                base: v,
                layout: LayoutRef::Dyn,
                field: 1,
            },
        )?;
        Ok((dict, inner))
    }

    /// A new `dyn` value of the dictionary `dict` and the uniform `value`.
    fn alloc_dyn(&mut self, dict: Operand, value: Operand) -> Result<Operand, Ice> {
        Ok(Operand::Local(self.define(
            Repr::Value,
            Rvalue::Alloc {
                layout: LayoutRef::Dyn,
                fields: vec![dict, value],
            },
        )?))
    }

    /// `value` converted to `dyn iface` (§8.6, D-168): a new `dyn` value of
    /// `dict` and the value as a uniform word. A `dyn J` value is not
    /// packaged again (D-502): converted to `dyn` of an interface `J`
    /// embeds, it gets the embedded dictionary from its own; converted to
    /// `dyn` of an empty interface, it keeps its descriptor.
    pub(super) fn dyn_coerce(
        &mut self,
        value: ExprId,
        iface: DefId,
        dict: &Dict,
        span: Span,
    ) -> Result<Option<Operand>, Ice> {
        let from = self.ty(value)?;
        let Some(v) = self.expr(value, false)? else {
            return Ok(None);
        };
        if let TyKind::Dyn { iface: has, .. } = self.cx.defs.globals.types.kind(from) {
            let has = *has;
            return self.dyn_to_dyn(v, has, iface, dict).map(Some);
        }
        let v = self.to_uniform(v, from)?;
        let Some(d) = self.dict(dict, span)? else {
            return Ok(None);
        };
        self.alloc_dyn(d, v).map(Some)
    }

    /// The `dyn has` value `v` converted to `dyn iface` (D-502).
    fn dyn_to_dyn(
        &mut self,
        v: Operand,
        has: DefId,
        iface: DefId,
        dict: &Dict,
    ) -> Result<Operand, Ice> {
        if has == iface {
            return Ok(v);
        }
        let v = self.dict_local(v)?;
        let (inner_dict, inner) = self.dyn_parts(v)?;
        if let Some(path) = embed_path(self.cx, has, iface)? {
            // `has` embeds `iface`: its dictionary holds `iface`'s.
            if !matches!(dict, Dict::Dyn { .. }) {
                return Err(Ice::new(format!(
                    "a `dyn` value converted to an interface it embeds with {dict:?}"
                )));
            }
            let mut cur = inner_dict;
            for (layout, field) in path {
                cur = self.define(
                    Repr::Value,
                    Rvalue::Field {
                        base: cur,
                        layout,
                        field,
                    },
                )?;
            }
            return self.alloc_dyn(Operand::Local(cur), Operand::Local(inner));
        }
        // An empty interface: a dictionary of no functions that keeps the
        // descriptor the value carries (§8.6.1).
        let shape = IfaceShape::of(self.cx, has)?;
        let desc = self.define(
            Repr::Value,
            Rvalue::Field {
                base: inner_dict,
                layout: shape.layout()?,
                field: 0,
            },
        )?;
        let empty = self.empty_dict(iface, desc)?;
        self.alloc_dyn(empty, Operand::Local(inner))
    }

    /// A dictionary of the empty interface `iface` for the type `desc`
    /// describes, built here: the descriptor, then the dictionaries of
    /// the (empty) interfaces it embeds.
    fn empty_dict(&mut self, iface: DefId, desc: Local) -> Result<Operand, Ice> {
        let shape = IfaceShape::of(self.cx, iface)?;
        if !shape.fns.is_empty() {
            return Err(Ice::new(format!(
                "a `dyn` value converted to {iface:?}, which it does not embed"
            )));
        }
        let mut fields = Vec::with_capacity(shape.embeds.len().saturating_add(1));
        fields.push(Operand::Local(desc));
        for &j in &shape.embeds {
            fields.push(self.empty_dict(j, desc)?);
        }
        Ok(Operand::Local(self.define(
            Repr::Value,
            Rvalue::Alloc {
                layout: shape.layout()?,
                fields,
            },
        )?))
    }
}
