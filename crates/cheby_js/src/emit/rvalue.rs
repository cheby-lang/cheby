//! What each MIR instruction becomes as an expression.

use cheby_iface::{Ice, ItemSig, TyKind};
use cheby_mir::repr::repr_of;
use cheby_mir::{Callee, Const, LayoutRef, Local, Operand, Repr, RuntimeFn, Rvalue, Stmt};

use crate::ast::{self, BinOp, Expr, Site, StmtKind};
use crate::emit::build::{Builder, Val, function_value, slot_of};
use crate::emit::cfg::direct;
use crate::emit::{arith, dict_field};
use crate::record::Atom;

/// The locals that `s` reads, in order.
pub(super) fn locals_of(s: &Stmt) -> Vec<Local> {
    match s {
        Stmt::Assign { value, .. } | Stmt::Eval(value) => value
            .operands()
            .iter()
            .filter_map(Operand::local)
            .collect(),
        Stmt::Dup(l) | Stmt::Drop(l) | Stmt::DropKeep { local: l, .. } => vec![*l],
        Stmt::ClearUnwind => Vec::new(),
    }
}

/// Whether `s` only gives a value another name.
pub(super) fn is_free(s: &Stmt) -> bool {
    matches!(
        s,
        Stmt::Assign {
            value: Rvalue::Use(_) | Rvalue::Box { .. } | Rvalue::Unbox { .. },
            ..
        }
    )
}

/// Whether `s` can throw in code with counts.
pub(super) fn may_throw(s: &Stmt) -> bool {
    let (Stmt::Assign { value, .. } | Stmt::Eval(value)) = s else {
        return false;
    };
    match value {
        Rvalue::Call { .. }
        | Rvalue::CallForeign { .. }
        | Rvalue::CallJs { .. }
        | Rvalue::Checked { .. }
        | Rvalue::Bitwise { .. }
        | Rvalue::Wrapping { .. } => true,
        Rvalue::CallRuntime { func, .. } => !matches!(
            func,
            RuntimeFn::StrWithCapacity
                | RuntimeFn::StrAppend
                | RuntimeFn::StrEq
                | RuntimeFn::ListLength
                | RuntimeFn::EffectCheck
                | RuntimeFn::LoopCheck
        ),
        // A full stack while a small object is made leaks what it holds.
        Rvalue::Use(_)
        | Rvalue::Alloc { .. }
        | Rvalue::AllocPlaceholder { .. }
        | Rvalue::HoleAddr { .. }
        | Rvalue::StoreHole { .. }
        | Rvalue::InitField { .. }
        | Rvalue::Field { .. }
        | Rvalue::ReadLayout { .. }
        | Rvalue::LoadConst(_)
        | Rvalue::Box { .. }
        | Rvalue::Unbox { .. }
        | Rvalue::Compare { .. }
        | Rvalue::FloatArith { .. }
        | Rvalue::FloatNeg { .. }
        | Rvalue::Convert { .. }
        | Rvalue::FloatSqrt { .. }
        | Rvalue::Not(_)
        | Rvalue::ReadTag { .. }
        | Rvalue::DropReuse { .. }
        | Rvalue::AllocReuse { .. } => false,
    }
}

/// Whether `s` can go when nothing reads its result.
pub(super) fn is_removable(s: &Stmt) -> bool {
    let Stmt::Assign { value, .. } = s else {
        return false;
    };
    match value {
        Rvalue::Use(_)
        | Rvalue::Alloc { .. }
        | Rvalue::HoleAddr { .. }
        | Rvalue::Field { .. }
        | Rvalue::LoadConst(_)
        | Rvalue::Box { .. }
        | Rvalue::Unbox { .. }
        | Rvalue::Compare { .. }
        | Rvalue::FloatArith { .. }
        | Rvalue::Bitwise { .. }
        | Rvalue::FloatNeg { .. }
        | Rvalue::Convert { .. }
        | Rvalue::FloatSqrt { .. }
        | Rvalue::Not(_)
        | Rvalue::ReadTag { .. } => true,
        Rvalue::CallRuntime { func, .. } => matches!(
            func,
            RuntimeFn::StrWithCapacity
                | RuntimeFn::StrAppend
                | RuntimeFn::StrEq
                | RuntimeFn::ListLength
                | RuntimeFn::ListGet
                | RuntimeFn::ListGetFloat
                | RuntimeFn::ListGetF32
        ),
        Rvalue::Call { .. }
        | Rvalue::CallForeign { .. }
        | Rvalue::CallJs { .. }
        | Rvalue::AllocPlaceholder { .. }
        | Rvalue::StoreHole { .. }
        | Rvalue::InitField { .. }
        | Rvalue::ReadLayout { .. }
        | Rvalue::Checked { .. }
        | Rvalue::Wrapping { .. }
        | Rvalue::DropReuse { .. }
        | Rvalue::AllocReuse { .. } => false,
    }
}

impl<'a> Builder<'_, 'a> {
    /// The instruction that defines `dst`, a local of the MIR function
    /// `source`.
    pub(super) fn assign(&mut self, source: usize, dst: Local, value: &'a Rvalue) -> Result<(), Ice> {
        let l = self.cfg.local(source, dst);
        let e = match value {
            Rvalue::Use(op) => {
                self.copy_known(source, op, l)?;
                self.operand(source, op)?
            }
            Rvalue::Call { callee, args } => {
                self.locate(source, dst, callee)?;
                self.call(source, callee, args, false)?
            }
            Rvalue::CallJs { callee, args } => {
                return self.call_js(source, Some(dst), callee, args);
            }
            Rvalue::CallRuntime { func, args } => self.runtime_call(source, *func, args)?,
            Rvalue::Alloc { layout, fields } => return self.alloc(source, l, *layout, fields),
            Rvalue::AllocPlaceholder { layout } => {
                let LayoutRef::Tuple(_) = layout else {
                    return Err(Ice::new("only a tuple is filled field by field"));
                };
                let e = self.cx.object(*layout, Vec::new())?;
                self.name(l, e)?;
                return self.flag_open(l);
            }
            Rvalue::HoleAddr {
                base,
                layout,
                field,
            } => {
                let base = self.operand(source, &Operand::Local(*base))?;
                let (base, slot) = slot_of(base, *layout, *field);
                return self.set(l, Val::Hole(base, slot));
            }
            Rvalue::Field {
                base,
                layout,
                field,
            } => return self.field(source, l, *base, *layout, *field),
            Rvalue::LoadConst(def) => {
                let ItemSig::Const(sig) = &self.cx.defs.item(*def)?.sig else {
                    return Err(Ice::new(format!("{def:?} is no constant")));
                };
                let repr = repr_of(sig.ty, self.cx.defs.globals);
                let symbol = self.cx.item_of(*def)?;
                if matches!(
                    self.cx.defs.globals.types.kind(sig.ty),
                    TyKind::Fn { .. }
                ) {
                    self.know(l, vec![Atom::Item(symbol)]);
                }
                self.boxed(Expr::Sym(symbol), repr)?
            }
            Rvalue::Box { value, from } => {
                let e = self.operand(source, value)?;
                self.know(l, Vec::new());
                self.boxed(e, *from)?
            }
            Rvalue::Unbox { value, to } => {
                let e = self.operand(source, value)?;
                self.unboxed(e, *to)?
            }
            Rvalue::Checked {
                op,
                lhs,
                rhs,
                repr,
                loc,
            } => {
                let loc = self.string(source, *loc)?;
                let (mut a, mut b) = self.pair(source, lhs, rhs)?;
                if arith::checked_twice(*op, *repr, &b) {
                    (a, b) = self.named_pair(a, b)?;
                }
                arith::checked(self.cx, *op, a, b, *repr, loc)?
            }
            Rvalue::Compare { op, lhs, rhs, repr } => {
                let (mut a, mut b) = self.pair(source, lhs, rhs)?;
                if arith::compare_twice(*repr, &a, &b) {
                    (a, b) = self.named_pair(a, b)?;
                }
                arith::compare(*op, a, b, *repr)
            }
            Rvalue::FloatArith { op, lhs, rhs, repr } => {
                let (a, b) = self.pair(source, lhs, rhs)?;
                arith::float_arith(*op, a, b, *repr)?
            }
            Rvalue::Bitwise { op, lhs, rhs, repr } => {
                let (a, b) = self.pair(source, lhs, rhs)?;
                let loc = self.here();
                arith::bitwise(self.cx, *op, a, b, *repr, loc)?
            }
            Rvalue::Wrapping { op, lhs, rhs, repr } => {
                let (a, b) = self.pair(source, lhs, rhs)?;
                let loc = self.here();
                arith::wrapping(self.cx, *op, a, b, *repr, loc)?
            }
            Rvalue::FloatNeg { value, .. } => arith::negated(self.operand(source, value)?),
            Rvalue::FloatSqrt { value, repr } => {
                arith::float_sqrt(self.operand(source, value)?, *repr)
            }
            Rvalue::Convert { value, from, to } => {
                let e = self.operand(source, value)?;
                arith::convert(self.cx, e, *from, *to)?
            }
            Rvalue::Not(op) => self.operand(source, op)?.negated(),
            Rvalue::ReadTag { base, .. } => self.operand(source, base)?.member("t"),
            Rvalue::StoreHole { .. }
            | Rvalue::InitField { .. }
            | Rvalue::ReadLayout { .. }
            | Rvalue::CallForeign { .. }
            | Rvalue::DropReuse { .. }
            | Rvalue::AllocReuse { .. } => return Err(unexpected(value)),
        };
        self.define(l, e)
    }

    /// An instruction without a result.
    pub(super) fn eval(&mut self, source: usize, value: &'a Rvalue) -> Result<(), Ice> {
        match value {
            Rvalue::StoreHole { hole, value } => {
                self.escapes(source, std::slice::from_ref(value))?;
                let e = self.operand(source, value)?;
                let Operand::Local(l) = hole else {
                    return Err(Ice::new("a hole is a local"));
                };
                let l = self.cfg.local(source, *l);
                let target = match self.vals.get(l) {
                    Some(Val::Hole(base, slot)) => slot.of(base.clone()),
                    _ => return Err(Ice::new("a store into no hole")),
                };
                self.emit(StmtKind::Store(target, e))
            }
            Rvalue::InitField {
                obj,
                layout,
                field,
                value,
            } => {
                self.escapes(source, std::slice::from_ref(value))?;
                let e = self.operand(source, value)?;
                let base = self.operand(source, &Operand::Local(*obj))?;
                let (base, slot) = slot_of(base, *layout, *field);
                self.emit(StmtKind::Store(slot.of(base), e))
            }
            Rvalue::CallJs { callee, args } => self.call_js(source, None, callee, args),
            // It stops the evaluation of a constant, which is native's.
            Rvalue::CallRuntime {
                func: RuntimeFn::EffectCheck | RuntimeFn::LoopCheck,
                ..
            } => Ok(()),
            Rvalue::Call { callee, args } => {
                let e = self.call(source, callee, args, false)?;
                self.emit(StmtKind::Expr(e))
            }
            Rvalue::CallRuntime { func, args } => {
                let e = self.runtime_call(source, *func, args)?;
                self.emit(StmtKind::Expr(e))
            }
            Rvalue::Use(_)
            | Rvalue::CallForeign { .. }
            | Rvalue::Alloc { .. }
            | Rvalue::AllocPlaceholder { .. }
            | Rvalue::HoleAddr { .. }
            | Rvalue::Field { .. }
            | Rvalue::ReadLayout { .. }
            | Rvalue::LoadConst(_)
            | Rvalue::Box { .. }
            | Rvalue::Unbox { .. }
            | Rvalue::Checked { .. }
            | Rvalue::Compare { .. }
            | Rvalue::FloatArith { .. }
            | Rvalue::Bitwise { .. }
            | Rvalue::FloatNeg { .. }
            | Rvalue::Convert { .. }
            | Rvalue::FloatSqrt { .. }
            | Rvalue::Wrapping { .. }
            | Rvalue::Not(_)
            | Rvalue::ReadTag { .. }
            | Rvalue::DropReuse { .. }
            | Rvalue::AllocReuse { .. } => Err(unexpected(value)),
        }
    }

    /// The location of the statement, for a panic that only JS has.
    fn here(&self) -> Expr {
        match (&self.cx.mir.source, self.at) {
            (Some(file), Some((line, column))) => {
                Expr::Str(format!("{file}:{line}:{column}").into())
            }
            _ => Expr::Undefined,
        }
    }

    /// Two operands, in order.
    fn pair(&mut self, source: usize, a: &Operand, b: &Operand) -> Result<(Expr, Expr), Ice> {
        let mut both = self.operands(source, &[a, b])?.into_iter();
        both.next()
            .zip(both.next())
            .ok_or_else(|| Ice::new("an operand was lost"))
    }

    /// `a` and `b` as names or literals.
    fn named_pair(&mut self, a: Expr, b: Expr) -> Result<(Expr, Expr), Ice> {
        let a = self.named(a)?;
        Ok((a, self.named(b)?))
    }

    /// The value `e` of `from` in a generic position (D-2264).
    pub(super) fn boxed(&mut self, e: Expr, from: Repr) -> Result<Expr, Ice> {
        Ok(match from {
            Repr::Float => Expr::New(self.cx.rt("$Float")?, vec![e]),
            Repr::F32 => Expr::New(self.cx.rt("$F32")?, vec![e]),
            Repr::Value
            | Repr::Int
            | Repr::Bool
            | Repr::I8
            | Repr::I16
            | Repr::I32
            | Repr::I64
            | Repr::U8
            | Repr::U16
            | Repr::U32
            | Repr::U64 => e,
        })
    }

    /// The generic value `e` as one of `to`.
    pub(super) fn unboxed(&mut self, e: Expr, to: Repr) -> Result<Expr, Ice> {
        let class = match to {
            Repr::Float => self.cx.rt("$Float")?,
            Repr::F32 => self.cx.rt("$F32")?,
            Repr::Value
            | Repr::Int
            | Repr::Bool
            | Repr::I8
            | Repr::I16
            | Repr::I32
            | Repr::I64
            | Repr::U8
            | Repr::U16
            | Repr::U32
            | Repr::U64 => return Ok(e),
        };
        Ok(match e {
            Expr::New(c, mut args) if c == class && args.len() == 1 => {
                args.pop().unwrap_or(Expr::Undefined)
            }
            e => e.member("v"),
        })
    }

    /// Field `n` of `base`.
    fn field(
        &mut self,
        source: usize,
        l: usize,
        base: Local,
        layout: LayoutRef,
        n: u32,
    ) -> Result<(), Ice> {
        let b = self.cfg.local(source, base);
        if let LayoutRef::Closure(_) = layout {
            let capture = usize::try_from(n)
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|n| self.env.get(n))
                .cloned();
            if self.this != Some(b) {
                return Err(Ice::new("a field of a closure that is not the running one"));
            }
            let (e, known) = capture.ok_or_else(|| Ice::new("a closure without a capture"))?;
            self.know(l, known);
            return self.define(l, e);
        }
        if let LayoutRef::Dict { fns, .. } = layout {
            let index = usize::try_from(n).unwrap_or(usize::MAX);
            let known = if n == 0 {
                Some(Vec::new())
            } else {
                self.known.get(b).cloned().flatten()
            };
            if let Some(known) = known {
                self.know(l, known);
            }
            let e = self.operand(source, &Operand::Local(base))?;
            return self.define(l, e.member(&dict_field(index, fns)));
        }
        let e = self.operand(source, &Operand::Local(base))?;
        let e = match layout {
            LayoutRef::Dyn => e.member(if n == 0 { "d" } else { "v" }),
            LayoutRef::Desc { .. } if n == 0 => e.member("n"),
            LayoutRef::Desc { .. } => Expr::Index(
                Box::new(e.member("a")),
                Box::new(Expr::int(i64::from(n).saturating_sub(1))),
            ),
            LayoutRef::DescNominal => e.member(if n == 0 { "n" } else { "m" }),
            LayoutRef::Ctor(_) | LayoutRef::Tuple(_) => {
                let (base, slot) = slot_of(e, layout, n);
                slot.of(base)
            }
            LayoutRef::Builtin(_) | LayoutRef::Closure(_) | LayoutRef::Dict { .. } => {
                return Err(Ice::new(format!("a field of {layout:?}")));
            }
        };
        self.define(l, e)
    }

    /// A new object, for the local `l`.
    fn alloc(
        &mut self,
        source: usize,
        l: usize,
        layout: LayoutRef,
        fields: &'a [Operand],
    ) -> Result<(), Ice> {
        if let LayoutRef::Closure(_) = layout {
            let Some((Operand::Const(Const::Code(key)), captures)) = fields.split_first() else {
                return Err(Ice::new("a closure without code"));
            };
            let mut env = Vec::with_capacity(captures.len());
            let mut held = Vec::new();
            for c in captures {
                let known = self.known_of(source, c)?;
                let e = self.operand(source, c)?;
                let e = self.captured(e)?;
                if self.may_hold(source, c) {
                    held.push(e.clone());
                }
                env.push((e, known));
            }
            let this = self.item.var(self.name_of(l))?;
            let mut value = function_value(self.cx, self.item, *key, env, Expr::Var(this))?;
            if !held.is_empty() {
                let flag = self.cx.rt("$fc")?;
                value.expr = Expr::pure(flag, vec![value.expr, Expr::Array(held)]);
            }
            self.know(l, vec![value.atom]);
            if value.names_itself {
                self.emit(StmtKind::Let(this, Some(value.expr)))?;
                return self.set(l, Val::Atom(Expr::Var(this)));
            }
            return self.define(l, value.expr);
        }
        if let LayoutRef::Dict { .. } = layout {
            let mut known = Vec::new();
            for op in fields {
                known.extend(self.known_of(source, op)?.into_iter().filter(|a| *a != Atom::Data));
            }
            known.sort();
            known.dedup();
            self.know(l, known);
        } else {
            self.escapes(source, fields)?;
        }
        let ops: Vec<&Operand> = fields.iter().collect();
        let values = self.operands(source, &ops)?;
        let e = self.cx.object(layout, values)?;
        if self.item.counted && self.cfg.is_open(l) {
            self.name(l, e)?;
            return self.flag_open(l);
        }
        let holds = !matches!(layout, LayoutRef::Dict { .. })
            && fields.iter().any(|op| self.may_hold(source, op));
        let e = if holds {
            Expr::pure(self.cx.rt("$f")?, vec![e])
        } else {
            e
        };
        self.define(l, e)
    }

    /// Whether `op` may hold a handle, in code with counts.
    fn may_hold(&self, source: usize, op: &Operand) -> bool {
        op.local().is_some_and(|l| {
            let l = self.cfg.local(source, l);
            self.counts.get(l).copied().unwrap_or(false)
        })
    }

    /// Flags the new object `l`, which has a field that gets its value later,
    /// since that value may hold a handle.
    fn flag_open(&mut self, l: usize) -> Result<(), Ice> {
        if !self.counts.get(l).copied().unwrap_or(false) {
            return Ok(());
        }
        let Some(Val::Atom(e)) = self.vals.get(l).cloned() else {
            return Err(Ice::new("an open object without a name"));
        };
        self.emit(StmtKind::Store(e.member("h"), Expr::int(1)))
    }

    /// A call of a runtime helper.
    fn runtime_call(
        &mut self,
        source: usize,
        func: RuntimeFn,
        args: &'a [Operand],
    ) -> Result<Expr, Ice> {
        match func {
            RuntimeFn::ListPush
            | RuntimeFn::ListPrepend
            | RuntimeFn::ListSet
            | RuntimeFn::StrAppend
            | RuntimeFn::ListAppend => self.escapes(source, args)?,
            RuntimeFn::StrWithCapacity => return Ok(Expr::Str("".into())),
            RuntimeFn::ListUnconsHead
            | RuntimeFn::ListUnconsHeadFloat
            | RuntimeFn::ListUnconsHeadF32 => {
                let e = if self.item.counted {
                    Expr::call(self.cx.runtime("list.mjs", "$listHead")?, Vec::new())
                } else {
                    let (list, at) = self
                        .head
                        .take()
                        .ok_or_else(|| Ice::new("a list's head without its rest"))?;
                    Expr::pure(self.cx.runtime("list.mjs", "$listAt")?, vec![list, at])
                };
                return self.unboxed(
                    e,
                    match func {
                        RuntimeFn::ListUnconsHeadFloat => Repr::Float,
                        RuntimeFn::ListUnconsHeadF32 => Repr::F32,
                        _ => Repr::Value,
                    },
                );
            }
            _ => {}
        }
        let ops: Vec<&Operand> = args.iter().collect();
        let mut values = self.operands(source, &ops)?;
        let list = |name: &str| ("list.mjs", name.to_owned());
        let (file, name) = match func {
            RuntimeFn::StrAppend | RuntimeFn::StrEq => {
                let b = values.pop().unwrap_or(Expr::Undefined);
                let a = values.pop().unwrap_or(Expr::Undefined);
                return Ok(if func == RuntimeFn::StrEq {
                    Expr::bin(BinOp::Same, a, b)
                } else {
                    joined(a, b)
                });
            }
            RuntimeFn::Equal => {
                if values
                    .iter()
                    .take(2)
                    .any(|e| matches!(e, Expr::Str(_) | Expr::Bool(_)))
                {
                    values.truncate(2);
                    let b = values.pop().unwrap_or(Expr::Undefined);
                    let a = values.pop().unwrap_or(Expr::Undefined);
                    return Ok(Expr::bin(BinOp::Same, a, b));
                }
                ("generic.mjs", "$equal".to_owned())
            }
            RuntimeFn::Debug => ("generic.mjs", "$debug".to_owned()),
            RuntimeFn::ListLength => {
                let e = values.pop().unwrap_or(Expr::Undefined);
                return Ok(e.member("n"));
            }
            RuntimeFn::ListPush => list("$listPush"),
            RuntimeFn::ListAppend => list("$listAppend"),
            RuntimeFn::ListPrepend => list("$listPrepend"),
            RuntimeFn::ListSet => list("$listSet"),
            RuntimeFn::ListSlice => list("$listSlice"),
            RuntimeFn::ListSliceOwned => list("$listSliceOwned"),
            RuntimeFn::ListGet | RuntimeFn::ListGetFloat | RuntimeFn::ListGetF32 => {
                let to = match func {
                    RuntimeFn::ListGetFloat => Repr::Float,
                    RuntimeFn::ListGetF32 => Repr::F32,
                    _ => Repr::Value,
                };
                // A float holds no handle, so it needs no count.
                let name = if self.item.counted && to == Repr::Value {
                    "$listGet"
                } else {
                    "$listAt"
                };
                let f = self.cx.runtime("list.mjs", name)?;
                return self.unboxed(self.reading(f, values), to);
            }
            RuntimeFn::ListUncons | RuntimeFn::ListUnconsOwned => {
                if self.item.counted {
                    list(if func == RuntimeFn::ListUncons {
                        "$listUncons"
                    } else {
                        "$listUnconsOwned"
                    })
                } else {
                    let mut named = Vec::with_capacity(values.len());
                    for e in values {
                        named.push(self.named(e)?);
                    }
                    let [xs, at, start, end] = <[Expr; 4]>::try_from(named)
                        .map_err(|_| Ice::new("a list is taken apart with four arguments"))?;
                    self.head = Some((xs.clone(), at));
                    let f = self.cx.runtime("list.mjs", "$listSlice")?;
                    return Ok(Expr::pure(f, vec![xs, start, end]));
                }
            }
            RuntimeFn::StrWithCapacity
            | RuntimeFn::EffectCheck
            | RuntimeFn::ScopeOpen
            | RuntimeFn::ScopeClose
            | RuntimeFn::ListUnconsHead
            | RuntimeFn::ListUnconsHeadFloat
            | RuntimeFn::ListUnconsHeadF32
            | RuntimeFn::MapFind
            | RuntimeFn::MapValueAt
            | RuntimeFn::MapUpsert
            | RuntimeFn::MapUpsertAddress
            | RuntimeFn::MapSlotTake
            | RuntimeFn::MapUpsertFound
            | RuntimeFn::MapUpsertStore
            | RuntimeFn::SortStart
            | RuntimeFn::HeapListStart
            | RuntimeFn::BufferStep
            | RuntimeFn::BufferFinish
            | RuntimeFn::HeapSlot
            | RuntimeFn::HeapPush
            | RuntimeFn::HeapPop
            | RuntimeFn::HeapHeapify
            | RuntimeFn::HeapFirst
            | RuntimeFn::HeapStep
            | RuntimeFn::PairLeft
            | RuntimeFn::PairRight
            | RuntimeFn::LoopCheck
            | RuntimeFn::BytesInRange
            | RuntimeFn::BytesByte
            | RuntimeFn::SplitNext
            | RuntimeFn::SplitPart => {
                return Err(Ice::new(format!(
                    "the runtime helper {} reached the JS emitter",
                    func.name()
                )));
            }
        };
        let f = self.cx.runtime(file, &name)?;
        Ok(
            if matches!(func, RuntimeFn::Equal | RuntimeFn::Debug) {
                Expr::call(f, values)
            } else {
                self.reading(f, values)
            },
        )
    }

    /// A call of a list function. Lists never change, so it has no effect,
    /// unless counts let it change a list in place.
    fn reading(&self, f: crate::record::SymbolId, args: Vec<Expr>) -> Expr {
        if self.item.counted {
            Expr::call(f, args)
        } else {
            Expr::pure(f, args)
        }
    }

    /// A call of a Cheby function.
    pub(super) fn call(
        &mut self,
        source: usize,
        callee: &'a Callee,
        args: &'a [Operand],
        tail: bool,
    ) -> Result<Expr, Ice> {
        // The code of a function value is called through the value.
        let (value, args) = match callee {
            Callee::Indirect(f) => (Some(Operand::Local(*f)), args),
            Callee::Code(key) if key.is_uniform() => {
                let (f, rest) = args
                    .split_first()
                    .ok_or_else(|| Ice::new("a call of a closure without it"))?;
                (Some(f.clone()), rest)
            }
            Callee::Direct(_) | Callee::Borrowing(..) | Callee::Code(_) => (None, args),
        };
        let mut known = Vec::with_capacity(args.len());
        for a in args {
            known.push(self.known_of(source, a)?);
        }
        let ops: Vec<&Operand> = value.iter().chain(args).collect();
        let mut values = self.operands(source, &ops)?;
        let callee = if let Some(f) = &value {
            self.escapes(source, args)?;
            let known = match self.known_of(source, f)? {
                k if k.is_empty() => vec![Atom::Data],
                k => k,
            };
            let rest = values.split_off(1);
            let f = values.pop().unwrap_or(Expr::Undefined);
            values = rest;
            let callee = if is_path(&f) { f } else { self.named(f)? };
            ast::Callee::Indirect { callee, known }
        } else {
            let symbol = match callee {
                Callee::Code(key) => {
                    let name = self
                        .cx
                        .function_name(*key)?
                        .ok_or_else(|| Ice::new(format!("a call of {key:?}")))?;
                    self.cx.item(&name)?
                }
                Callee::Direct(_) | Callee::Borrowing(..) | Callee::Indirect(_) => {
                    let def =
                        direct(callee).ok_or_else(|| Ice::new("a call without a callee"))?;
                    self.cx.item_of(def)?
                }
            };
            ast::Callee::Direct(symbol)
        };
        Ok(Expr::Site(Box::new(Site {
            callee,
            args: values,
            known,
            tail,
            at: self.at,
        })))
    }

    /// Notes where a wait in a call of std is, for a deadlock's report.
    fn locate(&mut self, source: usize, dst: Local, callee: &Callee) -> Result<(), Ice> {
        let f = self.cfg.source(source)?;
        let Some(&(_, loc)) = f.call_locs.iter().find(|(l, _)| *l == dst) else {
            return Ok(());
        };
        let Some(def) = direct(callee) else {
            return Ok(());
        };
        let name = self.cx.mir.name(def)?;
        let waits = cheby_mir::waits::FRAME_KEEPING
            .iter()
            .chain(cheby_mir::waits::FRAME_KEEPING_EXCEPTIONS)
            .chain(WAITS_OF_ITS_OWN)
            .any(|&(m, i)| m == &*name.module && i == &*name.item);
        if !waits {
            return Ok(());
        }
        let text = f
            .call_loc_strings
            .get(loc)
            .cloned()
            .ok_or_else(|| Ice::new("a call without its location"))?;
        self.waits_at(text)
    }
}

/// Functions of std that wait and whose frames native finds without the
/// tables of `cheby_mir::waits`: the module and the name of each.
const WAITS_OF_ITS_OWN: &[(&str, &str)] = &[
    ("std::fiber", "scope"),
    ("std::fiber", "timeout"),
    ("std::selector", "select"),
];

/// Whether `e` is a name or a field of one, which may be written twice.
fn is_path(e: &Expr) -> bool {
    match e {
        Expr::Var(_) | Expr::Sym(_) | Expr::FnValue(_) => true,
        Expr::Member(e, _) => is_path(e),
        Expr::Undefined
        | Expr::Null
        | Expr::Bool(_)
        | Expr::Num(_)
        | Expr::Str(_)
        | Expr::Temp
        | Expr::SetTemp(_)
        | Expr::Caught
        | Expr::Index(..)
        | Expr::Un(..)
        | Expr::Bin(..)
        | Expr::Cond(_)
        | Expr::New(..)
        | Expr::Call(..)
        | Expr::Pure(..)
        | Expr::Object(_)
        | Expr::Array(_)
        | Expr::Site(_)
        | Expr::Func(_) => false,
    }
}

/// The string `a` followed by `b`.
fn joined(a: Expr, b: Expr) -> Expr {
    match (a, b) {
        (Expr::Str(a), b) if a.is_empty() => b,
        (a, Expr::Str(b)) if b.is_empty() => a,
        (Expr::Str(a), Expr::Str(b)) => Expr::Str(format!("{a}{b}").into()),
        (a, b) => Expr::bin(BinOp::Add, a, b),
    }
}


fn unexpected(value: &Rvalue) -> Ice {
    Ice::new(format!("the JS emitter does not expect {value:?}"))
}

