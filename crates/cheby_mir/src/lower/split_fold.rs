//! A direct call of `list::fold` whose list is a direct call of
//! `string::split` (D-2147): the parts are taken one at a time and given
//! to the fold's function, and no list of them is built.
//!
//! `string::split`'s kernel builds a `List` of new strings, and
//! `list::fold` then walks it. Here generated code keeps a byte position
//! instead, and asks the runtime for one part at a time:
//!
//! ```text
//!          (text, separator, initial, f evaluated in order)
//!          goto head(initial, 0)
//! head(acc, pos):
//!          next = call_runtime split_next(text, separator, pos)
//!          more = compare ge int next, 0
//!          branch more -> body, done
//! body:    call_runtime loop_check()
//!          part = call_runtime split_part(text, separator, pos, next)
//!          acc2 = f(acc, part)
//!          goto head(acc2, next)
//! done:    result acc
//! ```
//!
//! The parts and their order are the kernel's, and so is each part's text:
//! a new string, or the text itself when the separator does not occur. The
//! function is called once per part, in order, with the accumulator the
//! last call returned, as `list::fold` calls it. The only change a
//! program can see is when the parts are made: the kernel made all of them
//! before the fold's other arguments were evaluated, and here each is made
//! right before its call, so the memory a fold holds at once is one part,
//! not all of them. Splitting raises only when memory runs out.
//!
//! The loop is no self tail call, so it makes the entry check itself
//! (`loop_check`), once per part, as `fold`'s own entry did: a long split
//! is still interrupted and cancelled. A known top-level function of two
//! uniform parameters is called directly; any other function through the
//! uniform convention (D-453), which the release profile devirtualizes and
//! inlines like any other call (D-1780). A function holding this loop has a
//! loop of its own, so the release inliner clones it and never inlines it
//! (D-1787).

use cheby_iface::{DefId, Ice, PackageId, Ty};
use cheby_types::thir::{self, Callee as ThirCallee, ExprId, ExprKind};

use crate::abi::abi_sig;
use crate::ir::{Callee, CmpOp, Const, Operand, RuntimeFn, Rvalue, Terminator};
use crate::lower::body::BodyCx;
use crate::repr::Repr;

/// The text and the separator of the `string::split` that a call of
/// `list::fold` folds over, as THIR expressions.
pub(super) struct SplitFold {
    text: ExprId,
    separator: ExprId,
}

impl BodyCx<'_, '_> {
    /// The split a call of `def` with `args` folds over, when `def` is
    /// `std::list::fold` and its list argument is a direct call of
    /// `std::string::split` (module documentation).
    ///
    /// # Errors
    ///
    /// An [`Ice`] for a def the build cannot read.
    pub(super) fn split_fold(&self, def: DefId, args: &[ExprId]) -> Result<Option<SplitFold>, Ice> {
        let [list, _, _] = args else {
            return Ok(None);
        };
        if !self.is_std_fn(def, "std::list", "fold")? {
            return Ok(None);
        }
        let e: &thir::Expr = self.expr_data(*list)?;
        let ExprKind::Call {
            callee: ThirCallee::Fn {
                def: split, dicts, ..
            },
            args: split_args,
        } = &e.kind
        else {
            return Ok(None);
        };
        let [text, separator] = **split_args else {
            return Ok(None);
        };
        if !dicts.is_empty() || !self.is_std_fn(*split, "std::string", "split")? {
            return Ok(None);
        }
        Ok(Some(SplitFold { text, separator }))
    }

    /// Whether `def` is the function `item` of the std module `module`.
    fn is_std_fn(&self, def: DefId, module: &str, item: &str) -> Result<bool, Ice> {
        if def.module == cheby_iface::ModuleId::BUILTIN
            || self.cx.defs.modules.try_get(def.module)?.package != PackageId::STD
        {
            return Ok(false);
        }
        let name = self.cx.defs.name(def)?;
        Ok(&*name.module == module && &*name.item == item)
    }

    /// A direct call of `list::fold` over `split`, whose own arguments
    /// `args` are the list, the initial value and the function (module
    /// documentation). In tail position (`tail`) the result is returned.
    /// `None` when an argument diverged.
    ///
    /// # Errors
    ///
    /// An [`Ice`] for malformed arguments.
    pub(super) fn call_split_fold(
        &mut self,
        split: &SplitFold,
        args: &[ExprId],
        ret_ty: Ty,
        tail: bool,
    ) -> Result<Option<Operand>, Ice> {
        let [_, initial, f] = *args else {
            return Err(Ice::new("list::fold: not three arguments"));
        };
        // Left to right, as the two calls evaluated them (§5.15.1).
        let mut ops = Vec::with_capacity(4);
        for e in [split.text, split.separator, initial, f] {
            let Some(op) = self.expr_as(e, Repr::Value)? else {
                return Ok(None);
            };
            ops.push(op);
        }
        let [text, separator, initial, f]: [Operand; 4] = ops
            .try_into()
            .map_err(|_| Ice::new("list::fold over string::split: four operands"))?;
        let direct = self.direct_fold_fn(&f)?;
        let callee = match (&f, direct) {
            (_, Some((def, _))) => Callee::Direct(def),
            (Operand::Local(l), None) => Callee::Indirect(*l),
            (Operand::Const(c), None) => Callee::Indirect(
                self.b
                    .assign(Repr::Value, Rvalue::Use(Operand::Const(c.clone())))?,
            ),
        };

        let head = self.b.new_block()?;
        let acc = self.b.add_block_param(head, Repr::Value)?;
        let pos = self.b.add_block_param(head, Repr::Int)?;
        let body = self.b.new_block()?;
        let done = self.b.new_block()?;
        self.terminate(Terminator::Goto {
            target: head,
            args: vec![initial, Operand::Const(Const::Int(0))],
        })?;

        self.b.switch_to(head)?;
        let next = self.b.assign(
            Repr::Int,
            Rvalue::CallRuntime {
                func: RuntimeFn::SplitNext,
                args: vec![text.clone(), separator.clone(), Operand::Local(pos)],
            },
        )?;
        let more = self.b.assign(
            Repr::Bool,
            Rvalue::Compare {
                op: CmpOp::Ge,
                lhs: Operand::Local(next),
                rhs: Operand::Const(Const::Int(0)),
                repr: Repr::Int,
            },
        )?;
        self.terminate(Terminator::Branch {
            cond: Operand::Local(more),
            then_: body,
            else_: done,
        })?;

        self.b.switch_to(body)?;
        self.b.call_runtime(RuntimeFn::LoopCheck, Vec::new())?;
        let part = self.b.assign(
            Repr::Value,
            Rvalue::CallRuntime {
                func: RuntimeFn::SplitPart,
                args: vec![text, separator, Operand::Local(pos), Operand::Local(next)],
            },
        )?;
        // A known function takes the accumulator in its own
        // representation; every Cheby function returns a uniform word.
        let acc_op = match direct {
            Some((_, repr)) => self.to_repr(Operand::Local(acc), Repr::Value, repr, ret_ty)?,
            None => Operand::Local(acc),
        };
        let folded = self.define(
            Repr::Value,
            Rvalue::Call {
                callee,
                args: vec![acc_op, Operand::Local(part)],
            },
        )?;
        self.terminate(Terminator::Goto {
            target: head,
            args: vec![Operand::Local(folded), Operand::Local(next)],
        })?;

        self.b.switch_to(done)?;
        self.kernel_result(Operand::Local(acc), Repr::Value, ret_ty, tail)
    }

    /// The top-level function `f` names, with the representation of its
    /// first parameter, when the loop can call it directly: given as a
    /// value, with no dictionary and two parameters, the second uniform, as
    /// a part is. Anything else is called through the uniform convention
    /// (D-453).
    fn direct_fold_fn(&self, f: &Operand) -> Result<Option<(DefId, Repr)>, Ice> {
        let Operand::Const(Const::FnValue(def)) = f else {
            return Ok(None);
        };
        self.cx.defs.replaced(*def)?;
        let sig = abi_sig(self.cx.defs.fn_sig(*def)?, self.cx.defs.globals);
        Ok(match *sig.params.as_slice() {
            [acc, Repr::Value] => Some((*def, acc)),
            _ => None,
        })
    }
}

#[cfg(test)]
#[path = "split_fold_tests.rs"]
mod tests;
