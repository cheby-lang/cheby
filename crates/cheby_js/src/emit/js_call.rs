//! Calls of functions in JS files (js-backend.md §5 and §8, D-2265 to D-2268).

use cheby_iface::Ice;
use cheby_mir::{JsCallee, JsParam, JsRet, JsValue, Local, Operand, Repr};

use crate::ast::{self, Expr, Site, StmtKind};
use crate::emit::build::Builder;
use crate::names;
use crate::record::SymbolId;

/// The std kernels that keep a function argument and call it only from
/// another fiber: it makes no call of theirs wait.
const KEEPERS: &[(&str, &str)] = &[("std::fiber", "sys_spawn"), ("std::selector", "sys_add_")];

/// The modules whose kernels tell a case of a property where they were
/// called: a handle of another case panics there, and a fiber is spawned
/// there (D-2029, D-2055).
const TELLERS: &[&str] = &[
    "std::channel",
    "std::digest",
    "std::fiber",
    "std::file",
    "std::net",
    "std::process",
    "std::selector",
    "std::seq",
];

/// The std kernels that panic where native has a result, because an `Int`
/// is smaller here (D-037). They take the place of the call as one more
/// argument, `location`, which nothing else tells.
pub(super) const LOCATED: &[(&str, &[&str])] = &[
    ("std::bigint", &["to_int"]),
    ("std::f32", &["ceil", "floor", "round", "truncate"]),
    ("std::float", &["ceil", "floor", "round", "truncate"]),
    (
        "std::int",
        &[
            "checked_add",
            "checked_mul",
            "checked_pow",
            "checked_sub",
            "from_i64",
            "from_u64",
            "parse",
            "parse_base",
            "wrapping_add",
            "wrapping_mul",
            "wrapping_sub",
        ],
    ),
];

/// Whether the kernel `callee` is one of [`LOCATED`].
fn is_located(callee: &JsCallee) -> bool {
    LOCATED
        .iter()
        .any(|(m, names)| *m == &*callee.module && names.contains(&&*callee.name))
}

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

    /// Notes where a wait in a JS function is, for a deadlock's report, and
    /// where a kernel of a handle is called, for the report of a property.
    fn locate_js(&mut self, source: usize, dst: Local, callee: &JsCallee) -> Result<(), Ice> {
        let is_told = callee.is_async || (callee.std && TELLERS.contains(&&*callee.module));
        if !is_told {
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
        let mut args = self.operands(source, &ops)?;
        if is_located(callee) {
            args.push(self.here());
            known.push(Vec::new());
        }
        self.item.makes_handles |= callee.makes_handles;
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

    /// A call of a package's function. What it throws becomes a panic at its
    /// declaration.
    fn package(
        &mut self,
        source: usize,
        callee: &'a JsCallee,
        args: &'a [Operand],
    ) -> Result<Expr, Ice> {
        self.item.makes_handles |= callee.makes_handles;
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
        let catch =
            vec![StmtKind::Throw(Expr::call(wrap, vec![Expr::Caught, name, loc])).at(self.at)];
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
