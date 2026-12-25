//! The entries of function packages that check an interface's contracts
//! (§8.5, D-2573, D-2576, D-2863): the code of each closure that a package
//! of an interface with contracts holds in place of the type's function,
//! [`FnKey::IfaceEntry`].
//!
//! The closure holds the unchecked package of the function's interface for
//! the type. The code has the uniform signature (D-453): it calls the
//! check of the `requires` clauses with that package as `Self`'s and the
//! arguments, wraps the function values among them where the interface's
//! types say so (D-2903), then calls the type's function, wraps the
//! function values of the result, calls the check of the `ensures`
//! clauses with the result, and returns the result. The entry of tail
//! calls neither wraps nor checks the result and tail-calls the function
//! (D-2552). Each check runs between [`RuntimeFn::ContractEnter`] and
//! [`RuntimeFn::ContractExit`], so inside a check made inside a check none
//! runs (D-2575). A check panics itself, at the clause that failed, which
//! the interface holds (D-2862), and a wrapper at the type that the
//! interface writes (D-2821).

use cheby_iface::{DefId, Ice, ItemSig, Ty, TyKind};
use cheby_types::thir::{Dict, DictFn};

use super::{IfaceShape, normalize};
use crate::abi::abi_sig;
use crate::builder::FunctionBuilder;
use crate::ir::{
    Abi, Callee, Const, FnKey, Function, LayoutRef, Local, Operand, RuntimeFn, Rvalue, Terminator,
};
use crate::lower::LowerCx;
use crate::repr::Repr;

/// The interface that declares the interface function `f`.
pub(super) fn declaring(cx: &LowerCx<'_>, f: DefId) -> Result<DefId, Ice> {
    cx.defs
        .item(f)?
        .parent
        .map(|p| DefId::new(f.module, p))
        .ok_or_else(|| Ice::new("an interface function without its interface"))
}

/// Whether a package of the type's functions `fns` can reach foreign
/// code, so the checks of its entries leave out the clauses that call
/// through `Self`'s package (D-2574, D-2864): a function that reaches it
/// itself, or through a package it is given and calls through. A package
/// given for a bound of the enclosing item, or carried by a `dyn` value,
/// is unknown here and counts as reaching it.
pub(super) fn reaches_foreign(cx: &LowerCx<'_>, fns: &[DictFn]) -> Result<bool, Ice> {
    for f in fns {
        let sig = cx.defs.fn_sig(f.def)?;
        let Some(reach) = sig.reach.as_deref() else {
            continue;
        };
        if reach.foreign.is_some() {
            return Ok(true);
        }
        for &b in &reach.bounds {
            let d = usize::try_from(b)
                .ok()
                .and_then(|b| f.dicts.get(b))
                .ok_or_else(|| Ice::new("a reach fact of a bound the function does not have"))?;
            if dict_reaches_foreign(cx, d)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Whether any of the packages `dicts` can reach foreign code, as
/// [`reaches_foreign`] says: a tuple's package reaches what its elements'
/// do (D-2864).
pub(super) fn dicts_reach_foreign(cx: &LowerCx<'_>, dicts: &[Dict]) -> Result<bool, Ice> {
    for d in dicts {
        if dict_reaches_foreign(cx, d)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// [`reaches_foreign`] for the package `dict`.
fn dict_reaches_foreign(cx: &LowerCx<'_>, dict: &Dict) -> Result<bool, Ice> {
    match normalize(cx, dict)? {
        Dict::Impl { fns, .. } => reaches_foreign(cx, &fns),
        Dict::Tuple { elems, .. } => dicts_reach_foreign(cx, &elems),
        Dict::Param { .. } | Dict::Embedded { .. } | Dict::Dyn { .. } => Ok(true),
    }
}

/// Whether the pair of `iface` and the type `ty`, whose functions are `fns`, is
/// proved. The line of a package's own pair is for every type argument and
/// every package of a bound (D-2990). That of std's supposes that the types
/// of the bounds keep the same contracts, so it counts where each of their
/// pairs is proved too (D-3044).
pub(super) fn pair_proved(
    cx: &LowerCx<'_>,
    iface: DefId,
    ty: Ty,
    fns: &[DictFn],
) -> Result<bool, Ice> {
    let TyKind::Named { def, .. } = cx.defs.globals.types.kind(ty) else {
        return Ok(false);
    };
    if !cx.pairs.holds(iface, *def) {
        return Ok(false);
    }
    if cx.pairs.supposes(iface, *def) {
        for f in fns {
            if !dicts_proved(cx, iface, &f.dicts)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Whether the pairs of the packages `dicts` with `iface` are all proved: not
/// that of a type that is not known here.
pub(super) fn dicts_proved(cx: &LowerCx<'_>, iface: DefId, dicts: &[Dict]) -> Result<bool, Ice> {
    for dict in dicts {
        let proved = match normalize(cx, dict)? {
            Dict::Impl { iface: of, ty, fns } => of == iface && pair_proved(cx, iface, ty, &fns)?,
            Dict::Tuple { elems, .. } => dicts_proved(cx, iface, &elems)?,
            Dict::Param { .. } | Dict::Embedded { .. } | Dict::Dyn { .. } => false,
        };
        if !proved {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The entry of the interface function `iface_fn`, of tail calls with
/// `tail`, whose checks leave out the clauses through `Self` with `omit`.
///
/// # Errors
///
/// An [`Ice`] if `iface_fn` is not an interface function with a check
/// readable through `cx`.
pub(in crate::lower) fn iface_entry(
    iface_fn: DefId,
    tail: bool,
    omit: bool,
    cx: &LowerCx<'_>,
) -> Result<Function, Ice> {
    let item = cx.defs.item(iface_fn)?;
    let ItemSig::InterfaceFn(sig) = &item.sig else {
        return Err(Ice::new(format!(
            "an entry for {iface_fn:?}, which is not an interface function"
        )));
    };
    let shape = IfaceShape::of(cx, declaring(cx, iface_fn)?)?;
    let n = shape.fn_index(cx, iface_fn)?;
    let checks = shape.checks.get(n).cloned().unwrap_or_default();
    if !checks.any() {
        return Err(Ice::new(format!(
            "an entry for {iface_fn:?}, which has no check"
        )));
    }
    let span = item
        .span
        .ok_or_else(|| Ice::new(format!("the interface function {iface_fn:?} has no span")))?;
    let mut b = FunctionBuilder::new(
        FnKey::IfaceEntry {
            iface_fn,
            tail,
            omit,
        },
        Abi::Cheby,
        Repr::Value,
        span,
    )?;
    b.set_entry_loc(&cx.location(span)?)?;
    let this = b.add_param(Repr::Value, None, None)?;
    let mut words = Vec::with_capacity(sig.params.len());
    for p in &sig.params {
        words.push(b.add_param(Repr::Value, Some(p.name), Some(p.ty))?);
    }
    let raw = b.assign(
        Repr::Value,
        Rvalue::Field {
            base: this,
            layout: LayoutRef::Closure(1),
            field: 1,
        },
    )?;
    if let Some(check) = checks.requires {
        call_check(&mut b, cx, check, raw, &words, omit)?;
    }
    let f = b.assign(
        Repr::Value,
        Rvalue::Field {
            base: raw,
            layout: shape.layout()?,
            field: shape.fn_field(cx, iface_fn)?,
        },
    )?;
    // The function gets the wrappers; the clauses see the values as the call
    // gave them, as those of a function do (D-2820).
    let mut args: Vec<Operand> = words.iter().map(|&w| Operand::Local(w)).collect();
    for &(param, wrap) in &checks.wraps {
        let arg = usize::try_from(param)
            .ok()
            .and_then(|i| Some((*words.get(i)?, args.get_mut(i)?)))
            .ok_or_else(|| Ice::new("an interface wraps a parameter its function has not"));
        let (word, arg) = arg?;
        *arg = Operand::Local(call_wrap(&mut b, cx, wrap, raw, word)?);
    }
    let callee = Callee::Indirect(f);
    if tail || !checks.of_result() {
        b.terminate(Terminator::TailCall { callee, args })?;
        return b.finish();
    }
    let mut result = b.assign(Repr::Value, Rvalue::Call { callee, args })?;
    if let Some(wrap) = checks.result_wrap {
        result = call_wrap(&mut b, cx, wrap, raw, result)?;
    }
    if let Some(check) = checks.ensures {
        let mut with_result = words.clone();
        with_result.push(result);
        call_check(&mut b, cx, check, raw, &with_result, omit)?;
    }
    b.terminate(Terminator::Return(Operand::Local(result)))?;
    b.finish()
}

/// `word`, an argument or the result, as the interface's function `wrap`
/// returns it: with its function values wrapped (D-2903). A wrapping calls
/// nothing of the program, so it runs at every level of checks.
fn call_wrap(
    b: &mut FunctionBuilder,
    cx: &LowerCx<'_>,
    wrap: DefId,
    raw: Local,
    word: Local,
) -> Result<Local, Ice> {
    cx.defs.replaced(wrap)?;
    let abi = abi_sig(cx.defs.fn_sig(wrap)?, cx.defs.globals);
    // A value that holds a function value is a uniform word.
    if *abi.params != [Repr::Value, Repr::Value] {
        return Err(Ice::new(format!(
            "the wrapping {wrap:?} does not take one value"
        )));
    }
    b.assign(
        Repr::Value,
        Rvalue::Call {
            callee: Callee::Direct(wrap),
            args: vec![Operand::Local(raw), Operand::Local(word)],
        },
    )
}

/// Calls the check `check` with the package `raw` as `Self`'s, the
/// uniform `words` in the representations it takes them, and `omit`,
/// between [`RuntimeFn::ContractEnter`] and [`RuntimeFn::ContractExit`]:
/// not at all inside a check made inside a check (D-2575).
fn call_check(
    b: &mut FunctionBuilder,
    cx: &LowerCx<'_>,
    check: DefId,
    raw: Local,
    words: &[Local],
    omit: bool,
) -> Result<(), Ice> {
    cx.defs.replaced(check)?;
    let abi = abi_sig(cx.defs.fn_sig(check)?, cx.defs.globals);
    let enter = b
        .call_runtime(RuntimeFn::ContractEnter, Vec::new())?
        .ok_or_else(|| Ice::new("contract_enter without a result"))?;
    let run = b.new_block()?;
    let after = b.new_block()?;
    b.terminate(Terminator::Branch {
        cond: Operand::Local(enter),
        then_: run,
        else_: after,
    })?;
    b.switch_to(run)?;
    let mut args = Vec::with_capacity(words.len().saturating_add(2));
    args.push(Operand::Local(raw));
    let reprs = abi.params.get(1..).unwrap_or_default();
    if reprs.len() != words.len().saturating_add(1) {
        return Err(Ice::new(format!(
            "the check {check:?} does not take its function's arguments"
        )));
    }
    for (&word, &repr) in words.iter().zip(reprs) {
        args.push(if repr == Repr::Value {
            Operand::Local(word)
        } else {
            Operand::Local(b.assign(
                repr,
                Rvalue::Unbox {
                    value: Operand::Local(word),
                    to: repr,
                },
            )?)
        });
    }
    args.push(Operand::Const(Const::Bool(omit)));
    b.assign(
        Repr::Value,
        Rvalue::Call {
            callee: Callee::Direct(check),
            args,
        },
    )?;
    b.call_runtime(RuntimeFn::ContractExit, Vec::new())?;
    b.terminate(Terminator::Goto {
        target: after,
        args: Vec::new(),
    })?;
    b.switch_to(after)
}
