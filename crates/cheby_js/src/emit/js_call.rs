//! Calls of functions in JS files (js-backend.md §5 and §8, D-2265 to D-2268).

use cheby_iface::Ice;
use cheby_mir::{JsCallee, JsParam, JsRet, JsValue, Local, Operand, Repr};

use crate::ast::{self, Expr, Site, StmtKind};
use crate::emit::build::Builder;
use crate::names;
use crate::record::SymbolId;

/// The std kernels that keep a function argument and call it only from
/// another fiber: it makes no call of theirs wait.
const KEEPERS: &[(&str, &str)] = &[
    ("std::fiber", "sys_spawn"),
    ("std::selector", "sys_add_"),
];

impl<'a> Builder<'_, 'a> {
    pub(super) fn call_js(
        &mut self,
        source: usize,
        dst: Option<Local>,
        callee: &'a JsCallee,
        args: &'a [Operand],
    ) -> Result<(), Ice> {
        if let Some(dst) = dst {
            self.locate_js(source, dst, callee)?;
        }
        let e = if callee.std {
            self.kernel(source, callee, args)?
        } else {
            self.package(source, callee, args)?
        };
        match dst {
            Some(dst) => {
                let l = self.cfg.local(source, dst);
                self.define(l, e)
            }
            None if e.has_effect() => self.emit(StmtKind::Expr(e)),
            None => Ok(()),
        }
    }

    /// Notes where a wait in a JS function is, for a deadlock's report.
    fn locate_js(&mut self, source: usize, dst: Local, callee: &JsCallee) -> Result<(), Ice> {
        if !callee.is_async {
            return Ok(());
        }
        let f = self.cfg.source(source)?;
        let text = f
            .call_locs
            .iter()
            .find(|(l, _)| *l == dst)
            .and_then(|&(_, loc)| f.call_loc_strings.get(loc))
            .cloned();
        match text {
            Some(text) => self.waits_at(text),
            None => Ok(()),
        }
    }

    /// Notes that the next wait is at `loc`.
    pub(super) fn waits_at(&mut self, loc: Box<str>) -> Result<(), Ice> {
        let at = Expr::Sym(self.cx.runtime("sched.mjs", "$at")?);
        self.emit(StmtKind::Store(at.member("l"), Expr::Str(loc)))
    }

    /// A call of a std kernel, which takes every value as it is.
    fn kernel(
        &mut self,
        source: usize,
        callee: &'a JsCallee,
        args: &'a [Operand],
    ) -> Result<Expr, Ice> {
        let keeps = KEEPERS
            .iter()
            .any(|(m, n)| *m == &*callee.module && callee.name.starts_with(n));
        let mut calls = Vec::new();
        for (n, p) in callee.params.iter().enumerate() {
            if let JsParam::Function(params) = p {
                let n = u32::try_from(n).map_err(|_| Ice::new("too many arguments"))?;
                let arity =
                    u32::try_from(params.len()).map_err(|_| Ice::new("too many parameters"))?;
                calls.push((n, arity));
            }
        }
        if keeps || calls.is_empty() {
            // The kernel may put the argument into data, such as a list.
            self.escapes(source, args)?;
            calls.clear();
        }
        let mut known = Vec::with_capacity(args.len());
        for a in args {
            known.push(self.known_of(source, a)?);
        }
        let ops: Vec<&Operand> = args.iter().collect();
        let args = self.operands(source, &ops)?;
        if self.makes_handle(callee) {
            self.item.makes_handles = true;
        }
        let symbol = self.foreign(callee)?;
        Ok(Expr::Site(Box::new(Site {
            callee: ast::Callee::Js {
                callee: symbol,
                waits: callee.is_async,
                calls,
            },
            args,
            known,
            tail: false,
            at: self.at,
        })))
    }

    /// Whether a std kernel can make a handle: only those of the modules
    /// that declare handle types do.
    fn makes_handle(&self, callee: &JsCallee) -> bool {
        matches!(
            &*callee.module,
            "std::channel"
                | "std::fiber"
                | "std::file"
                | "std::io"
                | "std::net"
                | "std::process"
                | "std::selector"
                | "std::stream"
                | "std::property"
        )
    }

    /// A call of a package's function. What it throws becomes a panic at its
    /// declaration.
    fn package(
        &mut self,
        source: usize,
        callee: &'a JsCallee,
        args: &'a [Operand],
    ) -> Result<Expr, Ice> {
        self.escapes(source, args)?;
        let ops: Vec<&Operand> = args.iter().collect();
        let mut values = Vec::with_capacity(args.len());
        for (e, p) in self.operands(source, &ops)?.into_iter().zip(&callee.params) {
            let e = match p {
                JsParam::Plain(_) => e,
                JsParam::External => e.member("v"),
                JsParam::Function(params) => {
                    let convert = params
                        .iter()
                        .map(|p| self.conversion(p))
                        .collect::<Result<Vec<_>, _>>()?;
                    let f = self.cx.runtime("sched.mjs", "$callback")?;
                    Expr::call(f, vec![e, Expr::Array(convert)])
                }
            };
            // A panic of an argument is none of the function.
            values.push(if e.has_effect() { self.named(e)? } else { e });
        }
        let name = Expr::Str(callee.name.clone());
        let loc = match callee.loc {
            Some(loc) => self.string(source, loc)?,
            None => Expr::Undefined,
        };
        let symbol = self.foreign(callee)?;
        let mut call = Expr::call(symbol, values);
        if callee.is_async {
            call = Expr::Site(Box::new(Site {
                callee: ast::Callee::Js {
                    callee: self.cx.runtime("sched.mjs", "$await")?,
                    waits: true,
                    calls: Vec::new(),
                },
                args: vec![call, name.clone(), loc.clone()],
                known: Vec::new(),
                tail: false,
                at: self.at,
            }));
        }
        let wrap = self.cx.runtime("sched.mjs", "$foreign")?;
        let catch = vec![
            StmtKind::Throw(Expr::call(wrap, vec![Expr::Caught, name, loc])).at(self.at),
        ];
        let result = match &callee.ret {
            JsRet::Nil => None,
            JsRet::Value(v) => Some((self.item.var(None)?, v)),
        };
        let Some((var, value)) = result else {
            let body = vec![StmtKind::Expr(call).at(self.at)];
            self.emit(StmtKind::Try(body, catch))?;
            return Ok(Expr::Undefined);
        };
        self.emit(StmtKind::Let(var, None))?;
        let body = vec![StmtKind::Assign(var, call).at(self.at)];
        self.emit(StmtKind::Try(body, catch))?;
        Ok(match value {
            JsValue::Plain(_) => Expr::Var(var),
            JsValue::External(ext) => {
                let wrap = self.external(ext)?;
                Expr::pure(wrap, vec![Expr::Var(var)])
            }
        })
    }

    /// The function that makes a value of the external type `ext`.
    fn external(&mut self, ext: &cheby_mir::JsExternal) -> Result<SymbolId, Ice> {
        self.item.makes_handles = true;
        self.cx.item(&names::item(&ext.module, &ext.name))
    }

    /// The function that makes a uniform value of what foreign code passes
    /// to a callback, or null.
    fn conversion(&mut self, value: &JsValue) -> Result<Expr, Ice> {
        Ok(match value {
            JsValue::Plain(Repr::Float) => Expr::Sym(self.cx.runtime("ffi.mjs", "floatNew")?),
            JsValue::Plain(Repr::F32) => Expr::Sym(self.cx.runtime("ffi.mjs", "f32New")?),
            JsValue::Plain(_) => Expr::Null,
            JsValue::External(ext) => Expr::Sym(self.external(ext)?),
        })
    }
}
