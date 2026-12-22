//! Wrappers of function values at refined function types (§4.4.3, D-2525,
//! D-2819 to D-2823).
//!
//! A function value that crosses a written function type with a refined
//! alias among its parameter types is wrapped: the wrapper is a closure
//! whose captures are the value and the text of the function type, and
//! whose code checks each argument against its parameter's refined aliases,
//! wraps the function values among the arguments in turn, then tail-calls
//! the value with them. The result is not checked (D-2525).
//!
//! - The text of the function type, its tag, names each alias and type by
//!   its path, so two crossings of the same function type have the same
//!   tag in every module (D-2822). A value already wrapped for the tag, or
//!   a wrapper around one, is not wrapped again
//!   ([`RuntimeFn::FnWrapped`]), so a callback passed down a recursion
//!   keeps one check per call.
//! - The wrapper's code is a closure of the owner, made once per shape and
//!   written type. A failed check of an argument panics with
//!   `precondition failed` at the written function type (D-2821).
//! - A value that holds function values, a `List`, a tuple or a value of a
//!   named type, is built again with its function values wrapped (D-2823).
//!   A named type is built again by a function of its own per shape, written
//!   type and owner, a continuation of the owner, which calls itself for a field of
//!   its own shape.

use cheby_diag::Span;
use cheby_iface::{CtorFields, DefId, Ice, ItemSig, REBUILD_SHAPES, Refine, Ty, TypeDefKind};

use crate::ir::{
    ArithOp, Callee, CmpOp, Const, FnKey, LayoutRef, Operand, RuntimeFn, Rvalue, Terminator,
};
use crate::layout::type_layouts;
use crate::lower::body::{BodyCx, new_builder};
use crate::lower::closure::owner_of;
use crate::lower::refine::{Fail, Walk, tag_type};
use crate::repr::Repr;

/// The layout of a wrapper: the code word, then the wrapped value and the
/// tag.
const WRAPPER: LayoutRef = LayoutRef::Closure(2);

impl BodyCx<'_, '_> {
    /// `value`, held in `repr`, after it crosses a written type of shape
    /// `shape` at `span`: with the function values in it wrapped where the
    /// shape says (D-2820), in `repr` still. `value` itself when the shape
    /// wraps nothing.
    pub(super) fn wrap_value(
        &mut self,
        value: Operand,
        repr: Repr,
        shape: &Refine,
        span: Span,
    ) -> Result<Operand, Ice> {
        let Some(wrap) = shape.wrap_part() else {
            return Ok(value);
        };
        let word = self.wrap_part(value, repr, &wrap, span)?;
        self.to_repr(word, Repr::Value, repr, Ty::ERROR)
    }

    /// `value`, held in `repr`, with the function values that `wrap`, a
    /// wrap part, describes wrapped, as a uniform word.
    fn wrap_part(
        &mut self,
        value: Operand,
        repr: Repr,
        wrap: &Refine,
        span: Span,
    ) -> Result<Operand, Ice> {
        match wrap {
            Refine::Param(_) | Refine::Check { .. } => {
                Err(Ice::new("a wrap part with a type parameter or a check"))
            }
            Refine::Fn(_) => {
                let f = self.wrap_local(value, repr)?;
                self.wrap_fn(f, wrap, span)
            }
            Refine::List(inner) => {
                let list = self.wrap_local(value, repr)?;
                self.rebuild_list(list, inner, span)
            }
            // No value of a set's element or a map's key can hold a function
            // value, which has no hash (§3.13), and a map's values are not
            // built again yet (D-2823).
            Refine::Set(_) | Refine::Map { .. } => {
                self.to_repr(value, repr, Repr::Value, Ty::ERROR)
            }
            Refine::Tuple(elems) => {
                let base = self.wrap_local(value, repr)?;
                let arity = u32::try_from(elems.len()).map_err(|_| Ice::new("a tuple too long"))?;
                let layout = LayoutRef::Tuple(arity);
                let mut fields = Vec::with_capacity(elems.len());
                for (i, elem) in (0_u32..).zip(elems.iter()) {
                    let field = self.define(
                        Repr::Value,
                        Rvalue::Field {
                            base,
                            layout,
                            field: i,
                        },
                    )?;
                    fields.push(match elem {
                        Some(elem) => {
                            self.wrap_part(Operand::Local(field), Repr::Value, elem, span)?
                        }
                        None => Operand::Local(field),
                    });
                }
                let tuple = self.define(Repr::Value, Rvalue::Alloc { layout, fields })?;
                Ok(Operand::Local(tuple))
            }
            Refine::Named { .. } => {
                let word = self.to_repr(value, repr, Repr::Value, Ty::ERROR)?;
                let Some(key) = self.rebuild_fn(wrap, span)? else {
                    return Ok(word);
                };
                let rebuilt = self.define(
                    Repr::Value,
                    Rvalue::Call {
                        callee: Callee::Code(key),
                        args: vec![word],
                    },
                )?;
                Ok(Operand::Local(rebuilt))
            }
        }
    }

    /// `value`, held in `repr`, as a local holding a uniform word.
    fn wrap_local(&mut self, value: Operand, repr: Repr) -> Result<crate::ir::Local, Ice> {
        let op = self.to_repr(value, repr, Repr::Value, Ty::ERROR)?;
        self.base_local(op)
    }

    /// The function value `f` wrapped for the function type `shape` at
    /// `span`, or `f` itself when it is already (D-2822).
    fn wrap_fn(&mut self, f: crate::ir::Local, shape: &Refine, span: Span) -> Result<Operand, Ice> {
        let text = self.tag_text(shape)?;
        let tag = self.string_const(&text)?;
        let done = self.new_block()?;
        let result = self.block_param(done, Repr::Value)?;
        let wrapped = self.wrap_rt(RuntimeFn::FnWrapped, vec![Operand::Local(f), tag.clone()])?;
        let keep = self.new_block()?;
        let make = self.new_block()?;
        self.terminate(Terminator::Branch {
            cond: Operand::Local(wrapped),
            then_: keep,
            else_: make,
        })?;
        self.switch_to(keep)?;
        self.goto(done, vec![Operand::Local(f)])?;
        self.switch_to(make)?;
        let code = self.wrapper_code(shape, span)?;
        let closure = self.define(
            Repr::Value,
            Rvalue::Alloc {
                layout: WRAPPER,
                fields: vec![
                    Operand::Const(Const::Code(code)),
                    Operand::Local(f),
                    tag.clone(),
                ],
            },
        )?;
        let marked = self.wrap_rt(
            RuntimeFn::FnWrap,
            vec![Operand::Local(closure), Operand::Local(f), tag],
        )?;
        self.goto(done, vec![Operand::Local(marked)])?;
        self.switch_to(done)?;
        Ok(Operand::Local(result))
    }

    /// The code of the wrappers of the function type `shape` written at
    /// `span`, a closure of the owner, made on first use.
    fn wrapper_code(&mut self, shape: &Refine, span: Span) -> Result<FnKey, Ice> {
        let owner = owner_of(self.b.key())?;
        if let Some(key) = self.pending.wrapper(owner, shape, span) {
            return Ok(key);
        }
        let key = self.pending.closure_key(owner)?;
        self.pending.note_wrapper(owner, shape.clone(), span, key);
        let b = new_builder(key, span, self.cx, self.pending)?;
        let saved = std::mem::replace(&mut self.b, b);
        let site = self.site.take();
        let made = self.wrapper_body(shape, span);
        let done = std::mem::replace(&mut self.b, saved);
        self.site = site;
        made?;
        self.pending.add_function(done.finish()?);
        Ok(key)
    }

    /// The body of [`Self::wrapper_code`]: `self` and one uniform word per
    /// parameter; the checks of the arguments, in order, between
    /// [`RuntimeFn::ContractEnter`] and [`RuntimeFn::ContractExit`]
    /// (D-2575); the wrapping of the function values among them; and the
    /// tail call of the wrapped value.
    fn wrapper_body(&mut self, shape: &Refine, span: Span) -> Result<(), Ice> {
        let Refine::Fn(params) = shape else {
            return Err(Ice::new("a wrapper of a shape that is not a function type"));
        };
        let this = self.b.add_param(Repr::Value, None, None)?;
        let mut args = Vec::with_capacity(params.len());
        for _ in params {
            args.push(self.b.add_param(Repr::Value, None, None)?);
        }
        let inner = self.define(
            Repr::Value,
            Rvalue::Field {
                base: this,
                layout: WRAPPER,
                field: 1,
            },
        )?;
        let checks: Vec<(usize, Refine)> = params
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.as_ref().and_then(Refine::check_part).map(|c| (i, c)))
            .collect();
        if !checks.is_empty() {
            self.guarded(|cx| {
                for (i, check) in &checks {
                    let arg = args
                        .get(*i)
                        .copied()
                        .ok_or_else(|| Ice::new("a wrapper's argument out of range"))?;
                    let root = format!("argument {}", i.saturating_add(1));
                    let at = Walk {
                        root: &root,
                        fail: Fail::Panic {
                            word: "precondition failed",
                            span,
                        },
                        span,
                    };
                    cx.walk_shape(Operand::Local(arg), Repr::Value, check, &mut Vec::new(), at)?;
                }
                Ok(Some(()))
            })?;
        }
        let mut ops = Vec::with_capacity(args.len());
        for (param, &arg) in params.iter().zip(&args) {
            ops.push(match param {
                Some(param) => self.wrap_value(Operand::Local(arg), Repr::Value, param, span)?,
                None => Operand::Local(arg),
            });
        }
        self.terminate(Terminator::TailCall {
            callee: Callee::Indirect(inner),
            args: ops,
        })
    }

    /// The new list of the elements of `list` with the function values in
    /// them wrapped as `inner` says.
    fn rebuild_list(
        &mut self,
        list: crate::ir::Local,
        inner: &Refine,
        span: Span,
    ) -> Result<Operand, Ice> {
        let len = self.wrap_rt(RuntimeFn::ListLength, vec![Operand::Local(list)])?;
        let header = self.new_block()?;
        let i = self.block_param(header, Repr::Int)?;
        let acc = self.block_param(header, Repr::Value)?;
        self.goto(
            header,
            vec![
                Operand::Const(Const::Int(0)),
                Operand::Const(Const::EmptyList),
            ],
        )?;
        self.switch_to(header)?;
        let more = self.define(
            Repr::Bool,
            Rvalue::Compare {
                op: CmpOp::Lt,
                lhs: Operand::Local(i),
                rhs: Operand::Local(len),
                repr: Repr::Int,
            },
        )?;
        let step = self.new_block()?;
        let exit = self.new_block()?;
        self.terminate(Terminator::Branch {
            cond: Operand::Local(more),
            then_: step,
            else_: exit,
        })?;
        self.switch_to(step)?;
        let elem = self.wrap_rt(
            RuntimeFn::ListGet,
            vec![Operand::Local(list), Operand::Local(i)],
        )?;
        let wrapped = self.wrap_part(Operand::Local(elem), Repr::Value, inner, span)?;
        let pushed = self.wrap_rt(RuntimeFn::ListPush, vec![Operand::Local(acc), wrapped])?;
        let next = self.define(
            Repr::Int,
            Rvalue::Wrapping {
                op: ArithOp::Add,
                lhs: Operand::Local(i),
                rhs: Operand::Const(Const::Int(1)),
                repr: Repr::Int,
            },
        )?;
        self.goto(header, vec![Operand::Local(next), Operand::Local(pushed)])?;
        self.switch_to(exit)?;
        Ok(Operand::Local(acc))
    }

    /// The function of the owner that builds a value of the named shape
    /// `shape` again with its function values wrapped for the type written at
    /// `span` (D-2823), made on first use; `None` past [`REBUILD_SHAPES`]
    /// shapes of that type, where the value is kept as it is.
    fn rebuild_fn(&mut self, shape: &Refine, span: Span) -> Result<Option<FnKey>, Ice> {
        let owner = owner_of(self.b.key())?;
        if let Some(key) = self.pending.rebuild(owner, shape, span) {
            return Ok(Some(key));
        }
        if self.pending.rebuilds_of(owner, span) >= REBUILD_SHAPES {
            return Ok(None);
        }
        let key = self.pending.continuation_key(owner)?;
        self.pending.note_rebuild(owner, shape.clone(), span, key);
        let b = new_builder(key, span, self.cx, self.pending)?;
        let saved = std::mem::replace(&mut self.b, b);
        let site = self.site.take();
        let made = self.rebuild_body(shape, span);
        let done = std::mem::replace(&mut self.b, saved);
        self.site = site;
        made?;
        self.pending.add_function(done.finish()?);
        Ok(Some(key))
    }

    /// The body of [`Self::rebuild_fn`]: a test of each constructor with a
    /// field to wrap, which builds the value again, and the value itself
    /// for the others.
    fn rebuild_body(&mut self, shape: &Refine, span: Span) -> Result<(), Ice> {
        let Refine::Named { def, args } = shape else {
            return Err(Ice::new("a rebuild of a shape that is not a named type"));
        };
        let word = self.b.add_param(Repr::Value, None, None)?;
        let defs = &self.cx.defs;
        let is_adt = |d: DefId| {
            matches!(
                defs.item(d).map(|item| &item.sig),
                Ok(ItemSig::Type(t)) if matches!(t.kind, TypeDefKind::Adt { .. })
            )
        };
        let mut ctors = Vec::new();
        for desc in type_layouts(*def, defs)? {
            let LayoutRef::Ctor(ctor) = desc.layout else {
                return Err(Ice::new(
                    "a constructor's layout that is not a constructor's",
                ));
            };
            let ItemSig::Ctor(sig) = &defs.item(ctor)?.sig else {
                return Err(Ice::new("a constructor without its signature"));
            };
            let tys: Vec<Ty> = match &sig.fields {
                CtorFields::Unit => Vec::new(),
                CtorFields::Positional(tys) => tys.to_vec(),
                CtorFields::Named(fields) => fields.iter().map(|&(_, t)| t).collect(),
            };
            let shapes: Vec<Option<Refine>> = tys
                .iter()
                .map(|&ty| {
                    Refine::of_ty(&defs.globals.types, ty, args, &is_adt)
                        .and_then(|s| s.wrap_part())
                })
                .collect();
            if shapes.iter().any(Option::is_some) {
                ctors.push((desc, tys, shapes));
            }
        }
        for (desc, tys, shapes) in ctors {
            let next = self.new_block()?;
            if !desc.only_ctor {
                let tag = self.define(
                    Repr::Int,
                    Rvalue::ReadTag {
                        base: Operand::Local(word),
                        ty: tag_type(desc.type_def),
                    },
                )?;
                let is = self.define(
                    Repr::Bool,
                    Rvalue::Compare {
                        op: CmpOp::Eq,
                        lhs: Operand::Local(tag),
                        rhs: Operand::Const(Const::Int(i64::from(desc.tag))),
                        repr: Repr::Int,
                    },
                )?;
                let this = self.new_block()?;
                self.terminate(Terminator::Branch {
                    cond: Operand::Local(is),
                    then_: this,
                    else_: next,
                })?;
                self.switch_to(this)?;
            }
            let mut fields = Vec::with_capacity(desc.fields.len());
            for ((i, field), (shape, &ty)) in
                (0_u32..).zip(&desc.fields).zip(shapes.iter().zip(&tys))
            {
                let read = self.define(
                    field.repr,
                    Rvalue::Field {
                        base: word,
                        layout: desc.layout,
                        field: i,
                    },
                )?;
                fields.push(match shape {
                    Some(shape) => {
                        let wrapped =
                            self.wrap_part(Operand::Local(read), field.repr, shape, span)?;
                        self.to_repr(wrapped, Repr::Value, field.repr, ty)?
                    }
                    None => Operand::Local(read),
                });
            }
            let rebuilt = self.alloc_ctor(&desc, fields)?;
            self.terminate(Terminator::Return(rebuilt))?;
            self.switch_to(next)?;
        }
        self.terminate(Terminator::Return(Operand::Local(word)))
    }

    /// The tag of the function type `shape` (D-2822): its text, with each
    /// alias and type named by its path.
    pub(super) fn tag_text(&self, shape: &Refine) -> Result<String, Ice> {
        let mut out = String::new();
        self.write_tag(shape, &mut out)?;
        Ok(out)
    }

    fn write_tag(&self, shape: &Refine, out: &mut String) -> Result<(), Ice> {
        let opt = |cx: &Self, part: Option<&Refine>, out: &mut String| {
            if let Some(part) = part {
                cx.write_tag(part, out)
            } else {
                out.push('_');
                Ok(())
            }
        };
        let list = |cx: &Self, parts: &[Option<Refine>], out: &mut String| {
            for (i, part) in parts.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                opt(cx, part.as_ref(), out)?;
            }
            Ok::<(), Ice>(())
        };
        match shape {
            Refine::Param(_) => return Err(Ice::new("a type parameter in a wrapper's tag")),
            Refine::Check { alias, inner } => {
                self.write_path(*alias, out)?;
                out.push('{');
                opt(self, inner.as_deref(), out)?;
                out.push('}');
            }
            Refine::List(inner) => {
                out.push_str("List<");
                self.write_tag(inner, out)?;
                out.push('>');
            }
            Refine::Set(inner) => {
                out.push_str("Set<");
                self.write_tag(inner, out)?;
                out.push('>');
            }
            Refine::Map { key, value } => {
                out.push_str("Map<");
                opt(self, key.as_deref(), out)?;
                out.push_str(", ");
                opt(self, value.as_deref(), out)?;
                out.push('>');
            }
            Refine::Tuple(elems) => {
                out.push('(');
                list(self, elems, out)?;
                out.push(')');
            }
            Refine::Named { def, args } => {
                self.write_path(*def, out)?;
                out.push('<');
                list(self, args, out)?;
                out.push('>');
            }
            Refine::Fn(params) => {
                out.push_str("fn(");
                list(self, params, out)?;
                out.push(')');
            }
        }
        Ok(())
    }

    /// The path of `def`, `module::Item`, or the bare name of a builtin.
    fn write_path(&self, def: DefId, out: &mut String) -> Result<(), Ice> {
        let name = self.cx.defs.name(def)?;
        if !name.module.is_empty() {
            out.push_str(&name.module);
            out.push_str("::");
        }
        out.push_str(&name.item);
        Ok(())
    }

    /// The result of the runtime helper `func`, which has one.
    fn wrap_rt(&mut self, func: RuntimeFn, args: Vec<Operand>) -> Result<crate::ir::Local, Ice> {
        self.b
            .call_runtime(func, args)?
            .ok_or_else(|| Ice::new(format!("runtime helper {} has no result", func.name())))
    }
}
