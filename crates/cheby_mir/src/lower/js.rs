//! Externals on `js` (§12.5.2): the wrappers of `@external(js, …)`
//! functions and the direct calls of std's kernels.
//!
//! A std function's kernel is a plain JS function in a file next to the
//! function's module. A direct call of the function is a
//! [`Rvalue::CallJs`] of the kernel at the call site, whatever the
//! function: a kernel finds the running fiber itself, so nothing of
//! `@std_context` or `@blocking` reaches `js`, and a backtrace there is the
//! host's stack (D-2280), so no frame is missed. Three kinds of call are
//! something else:
//!
//! - A kernel that is one instruction on native (`crate::kernels_instr`) is
//!   that instruction here too.
//! - `list::push`, `prepend` and `set` are the runtime helpers that a list
//!   literal also uses ([`RuntimeFn::ListPush`] and the others), which take
//!   the list over.
//! - Everything else that native generates in steps, the sorts, the heaps,
//!   `map::upsert` and a fold over `string::split`, is its kernel, which
//!   calls the function value it is given.
//!
//! A function whose result is checked has no kernel binding: its item makes
//! the wrapper's call ([`foreign_call`]), then checks the result, as on
//! native (D-2772).
//!
//! A package's external is always called through its wrapper, so one place
//! converts the arguments and the result and catches what foreign code
//! throws (D-2267). Arguments are borrowed and the result is owned, as on
//! native (D-187).

use cheby_iface::{
    DefId, FnSig, Ice, ItemSig, JsKernel, ModuleId, PackageId, Ty, TyKind, TypeDefKind,
};
use cheby_types::thir;

use crate::builder::FunctionBuilder;
use crate::ir::{
    Abi, Const, FnKey, Function, JsCallee, JsExternal, JsParam, JsRet, JsValue, Local, Operand,
    RuntimeFn, Rvalue, Stmt, Terminator,
};
use crate::lower::LowerCx;
use crate::lower::body::BodyCx;
use crate::repr::{Repr, repr_of};

/// The runtime helper that the std function with the native symbol
/// `symbol` is, when it takes its list over.
fn list_helper(symbol: &str) -> Option<RuntimeFn> {
    match symbol {
        "cheby_rt_std_list_push" => Some(RuntimeFn::ListPush),
        "cheby_rt_std_list_prepend" => Some(RuntimeFn::ListPrepend),
        "cheby_list_set" => Some(RuntimeFn::ListSet),
        _ => None,
    }
}

/// The function of `f`, whose `@external(js, …)` is `ext`: the call of the
/// JS function, with its result as a uniform word (D-453).
pub(super) fn lower_wrapper(
    f: &thir::FnDef,
    ext: &thir::JsExternal,
    sig: &FnSig,
    cx: &LowerCx<'_>,
) -> Result<Function, Ice> {
    if sig.generics.params.iter().any(|p| !p.bounds.is_empty()) {
        return Err(Ice::new(format!(
            "an external function with a bounded type parameter reached MIR at {:?}; \
             the front end reports E0045 (D-554)",
            ext.span
        )));
    }
    let globals = cx.defs.globals;
    let mut b = FunctionBuilder::new(FnKey::Item(f.def), Abi::Cheby, Repr::Value, f.span)?;
    b.set_entry_loc(&cx.location(f.span)?)?;
    let mut params = Vec::with_capacity(sig.params.len());
    for p in &sig.params {
        params.push(b.add_param(repr_of(p.ty, globals), Some(p.name), Some(p.ty))?);
    }
    let result = foreign_call(&mut b, f, ext, sig, cx, &params)?;
    b.terminate(Terminator::Return(result))?;
    b.finish()
}

/// The call of the JS function of `f`, whose `@external(js, …)` is `ext`
/// and whose parameters are `params`, into `b`: the result as a uniform
/// word (D-453). The wrapper returns it; the body of a function whose
/// result is checked checks it first (D-2772).
pub(super) fn foreign_call(
    b: &mut FunctionBuilder,
    f: &thir::FnDef,
    ext: &thir::JsExternal,
    sig: &FnSig,
    cx: &LowerCx<'_>,
    params: &[Local],
) -> Result<Operand, Ice> {
    let globals = cx.defs.globals;
    let std = cx.defs.modules.try_get(f.def.module)?.package == PackageId::STD;
    let location = cx.location(f.span)?;
    let args: Vec<Operand> = params.iter().map(|&p| Operand::Local(p)).collect();
    let symbol = f.native_external.as_ref().map(|e| &*e.symbol);
    let value = if let Some(func) = symbol.filter(|_| std).and_then(list_helper) {
        Rvalue::CallRuntime { func, args }
    } else {
        let loc = if std {
            None
        } else {
            Some(b.string(&location)?)
        };
        let kernel = JsKernel {
            file: ext.module.clone(),
            name: ext.name.clone(),
            is_async: ext.is_async,
        };
        let callee = Box::new(JsCallee {
            loc,
            ..callee_of(f.def, &kernel, sig, cx)?
        });
        Rvalue::CallJs { callee, args }
    };
    Ok(if sig.ret == Ty::NIL {
        b.push(Stmt::Eval(value))?;
        Operand::Const(Const::Nil)
    } else {
        let repr = repr_of(sig.ret, globals);
        let raw = b.assign(repr, value)?;
        if repr == Repr::Value {
            Operand::Local(raw)
        } else {
            Operand::Local(b.assign(
                Repr::Value,
                Rvalue::Box {
                    value: Operand::Local(raw),
                    from: repr,
                },
            )?)
        }
    })
}

/// The callee of a call of `def`, whose JS function is `kernel`, without a
/// location.
fn callee_of(
    def: DefId,
    kernel: &JsKernel,
    sig: &FnSig,
    cx: &LowerCx<'_>,
) -> Result<JsCallee, Ice> {
    let info = cx.defs.modules.try_get(def.module)?;
    let params = sig
        .params
        .iter()
        .map(|p| param_of(p.ty, cx))
        .collect::<Result<Vec<_>, Ice>>()?;
    let ret = if sig.ret == Ty::NIL {
        JsRet::Nil
    } else {
        JsRet::Value(value_of(sig.ret, cx)?)
    };
    Ok(JsCallee {
        module: info.path.to_string().into(),
        file: kernel.file.clone(),
        name: kernel.name.clone(),
        is_async: kernel.is_async,
        std: info.package == PackageId::STD,
        params,
        ret,
        makes_handles: makes_handles(sig, info.package == PackageId::STD, cx)?,
        loc: None,
    })
}

/// [`JsCallee::makes_handles`] of a function with the signature `sig`.
fn makes_handles(sig: &FnSig, std: bool, cx: &LowerCx<'_>) -> Result<bool, Ice> {
    if gives_handle(sig.ret, std, cx)? {
        return Ok(true);
    }
    for p in &sig.params {
        if let TyKind::Fn { params, .. } = cx.defs.globals.types.kind(p.ty) {
            for &given in params {
                if gives_handle(given, std, cx)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Whether a value of type `ty` that a JS function gives may hold a new
/// handle. A std kernel gives values of a type variable only as it got them,
/// and a package's function may give any value there.
fn gives_handle(ty: Ty, std: bool, cx: &LowerCx<'_>) -> Result<bool, Ice> {
    let parts = match cx.defs.globals.types.kind(ty) {
        TyKind::Error | TyKind::Never => return Ok(false),
        TyKind::Param(_) | TyKind::Dyn { .. } => return Ok(!std),
        TyKind::Fn { ret, .. } => std::slice::from_ref(ret),
        TyKind::Tuple(parts) => parts,
        TyKind::Named { def, args } if def.module == ModuleId::BUILTIN => args,
        TyKind::Named { .. } if !std => return Ok(!cx.defs.handle_free(ty)),
        TyKind::Named { def, args } => {
            let name = cx.defs.name(*def)?;
            let item = &cx.defs.item(*def)?.sig;
            if matches!(item, ItemSig::Type(t) if matches!(t.kind, TypeDefKind::External)) {
                // The runtime's map of a fiber's bindings is no handle object
                // (D-1584).
                return Ok(!(&*name.module == "std::context" && &*name.item == "Bindings"));
            }
            // Another module cannot see what an opaque type holds. So no
            // kernel of std gives a handle inside one, and std's own module,
            // which can see it, checks that.
            let is_own = cx.defs.own.is_some_and(|own| own.module == def.module);
            if is_own && args.is_empty() && !cx.defs.handle_free(ty) {
                return Err(Ice::new(format!(
                    "a kernel of std gives a handle inside a `{}::{}`",
                    name.module, name.item
                )));
            }
            args
        }
    };
    for &part in parts {
        if gives_handle(part, std, cx)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// How an argument of type `ty` crosses.
fn param_of(ty: Ty, cx: &LowerCx<'_>) -> Result<JsParam, Ice> {
    if let TyKind::Fn { params, .. } = cx.defs.globals.types.kind(ty) {
        let params = params
            .iter()
            .map(|&p| value_of(p, cx))
            .collect::<Result<Box<[_]>, Ice>>()?;
        return Ok(JsParam::Function(params));
    }
    Ok(match value_of(ty, cx)? {
        JsValue::Plain(repr) => JsParam::Plain(repr),
        JsValue::External(_) => JsParam::External,
    })
}

/// How foreign code hands over a value of type `ty`.
fn value_of(ty: Ty, cx: &LowerCx<'_>) -> Result<JsValue, Ice> {
    Ok(external_type(ty, cx)?.map_or_else(
        || JsValue::Plain(repr_of(ty, cx.defs.globals)),
        JsValue::External,
    ))
}

/// `ty` when it is an external type declared outside std (§12.5.3), whose
/// values hold a foreign one. A handle of std is its kernels' own object.
fn external_type(ty: Ty, cx: &LowerCx<'_>) -> Result<Option<JsExternal>, Ice> {
    let TyKind::Named { def, .. } = cx.defs.globals.types.kind(ty) else {
        return Ok(None);
    };
    let def = *def;
    if def.module == ModuleId::BUILTIN
        || !matches!(&cx.defs.item(def)?.sig, ItemSig::Type(t) if matches!(t.kind, TypeDefKind::External))
        || cx.defs.modules.try_get(def.module)?.package == PackageId::STD
    {
        return Ok(None);
    }
    let name = cx.defs.name(def)?;
    Ok(Some(JsExternal {
        module: name.module,
        name: name.item,
    }))
}

impl BodyCx<'_, '_> {
    /// A direct call of `def` on `js` at the call site, when `def` is bound
    /// to a kernel of std (module documentation); `Err(args)` gives the
    /// arguments back for every other function. `args` are lowered and in
    /// the parameters' representations.
    pub(super) fn call_js_kernel(
        &mut self,
        def: DefId,
        args: Vec<Operand>,
        ret_ty: Ty,
        tail: bool,
    ) -> Result<Result<Option<Operand>, Vec<Operand>>, Ice> {
        if def.module == ModuleId::BUILTIN {
            return Ok(Err(args));
        }
        let ItemSig::Fn(sig) = &self.cx.defs.item(def)?.sig else {
            return Ok(Err(args));
        };
        let Some(kernel) = sig.js_kernel.as_deref() else {
            return Ok(Err(args));
        };
        let globals = self.cx.defs.globals;
        let ret_repr = repr_of(sig.ret, globals);
        let symbol = sig.kernel.as_deref();
        if let Some(op) = symbol.and_then(crate::kernels_instr::op_of) {
            let params: Vec<Repr> = sig.params.iter().map(|p| repr_of(p.ty, globals)).collect();
            let value = crate::kernels_instr::rvalue(op, &params, ret_repr, args)?;
            let raw = self.b.assign(ret_repr, value)?;
            return self
                .kernel_result(Operand::Local(raw), ret_repr, ret_ty, tail)
                .map(Ok);
        }
        let value = if let Some(func) = symbol.and_then(list_helper) {
            Rvalue::CallRuntime { func, args }
        } else {
            let callee = Box::new(callee_of(def, kernel, sig, self.cx)?);
            Rvalue::CallJs { callee, args }
        };
        let (result, repr) = if sig.ret == Ty::NIL {
            self.emit(Stmt::Eval(value))?;
            (Operand::Const(Const::Nil), Repr::Value)
        } else {
            let is_kernel = matches!(value, Rvalue::CallJs { .. });
            let raw = self.b.assign(ret_repr, value)?;
            self.keep_type(raw, ret_ty)?;
            // A wait names the user's call in a deadlock's report, as on
            // native, where the caller keeps its frame for it (D-861).
            if is_kernel
                && self.b.records_call_locs()
                && let Some(site) = self.site
                && self.keeps_caller_frame(def)?
            {
                let location = self.cx.location(site)?;
                self.b.record_call_loc(raw, &location)?;
            }
            (Operand::Local(raw), ret_repr)
        };
        self.kernel_result(result, repr, ret_ty, tail).map(Ok)
    }
}

#[cfg(test)]
#[path = "js_tests.rs"]
mod tests;
