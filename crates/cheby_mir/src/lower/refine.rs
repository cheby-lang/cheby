//! Refined aliases checked where a value crosses a written type (§4.4.2,
//! §4.4.3, D-2523, D-2524).
//!
//! The checker gives each place that checks a refined alias a
//! [`Refined`]: the shape of what to check inside the value, and the name
//! its paths end with (D-2718). Lowered here, the walk visits the elements
//! of a `List` or a `Set`, the keys and values of a `Map`, the fields of
//! a tuple and the fields of a named type that hold its type arguments, and
//! calls each refined alias's check, `<Alias>$where`, inner checks first
//! (D-2527). It stops at the first check that fails (D-2720).
//!
//! - A `List`, a `Set` and a `Map` are walked by a loop in place; a set
//!   and a map are listed first with [`RuntimeFn::SetToList`] and
//!   [`RuntimeFn::MapToList`], in their per-process order (D-093, D-2720).
//! - A named type is walked by a function of its own per shape and owner,
//!   a continuation of the owner, which calls itself for a field of the
//!   same shape: a recursive type is walked to any depth, on the stack
//!   (D-2722). It returns `""`, or the message with the path inside it.
//! - A failure's message is `<word>: <text>`, where the text is what the
//!   check returned: `Alias: <condition>` or the `as` message, with the
//!   `left:` and `right:` lines of a comparison. A failure inside the
//!   value adds the line ` value: <path>`, such as
//!   `element 3 of ports` (D-2530, D-2721).

use cheby_diag::Span;
use cheby_iface::{CtorFields, DefId, Ice, ItemSig, Refine, Ty, TypeDefKind, builtin};
use cheby_types::thir::{ExprId, FieldRefined, Refined};

use crate::ir::{
    ArithOp, Callee, CmpOp, Const, LayoutRef, Local, Operand, PanicKind, RuntimeFn, Rvalue,
    TagType, Terminator,
};
use crate::layout::{ctor_layout, type_layouts};
use crate::lower::body::{BodyCx, new_builder};
use crate::lower::closure::owner_of;
use crate::repr::Repr;

/// The capacity a failure's message starts with.
const MESSAGE_CAPACITY: i64 = 96;

/// What a failed check of a refined alias does with its message.
#[derive(Clone, Copy, Debug)]
pub(super) enum Fail {
    /// Panics at `span` with `<word>: <text>`: a parameter's check at the
    /// call, and a return type's, a binding's and a closure parameter's
    /// at the written type (D-2554).
    Panic { word: &'static str, span: Span },
    /// Returns `<word>: <text>` from a contract's check, whose caller
    /// panics with it.
    Return { word: &'static str },
    /// Returns the text with the path inside the value so far, from a
    /// walk function, whose caller adds the rest of the path.
    Walk,
}

/// One step of the path from the checked value to the value that failed
/// (D-2721).
#[derive(Clone, Debug)]
enum Step {
    /// `element <i>` of a list, from 0.
    Element(Local),
    /// `member <debug text>` of a set.
    Member(Local),
    /// `key <debug text>` of a map.
    Key(Local),
    /// `the value at key <debug text>` of a map.
    ValueAt(Local),
    /// `field <i>` of a tuple, `field <name> of <Ctor>`.
    Text(String),
}

impl BodyCx<'_, '_> {
    /// Checks `value`, held in `repr`, against `refined` between
    /// [`RuntimeFn::ContractEnter`] and [`RuntimeFn::ContractExit`], as
    /// every check is (D-2575). A failure does what `fail` says;
    /// lowering goes on where every check held.
    pub(super) fn check_refined(
        &mut self,
        value: Operand,
        repr: Repr,
        refined: &Refined,
        fail: Fail,
    ) -> Result<(), Ice> {
        self.guarded(|cx| {
            cx.walk_refined(value, repr, refined, fail)?;
            Ok(Some(()))
        })?;
        Ok(())
    }

    /// A value checked against the refined aliases of the type written
    /// for it: an annotated `let`, `let assert` or `let guard`, a `use`
    /// binder or a constant (D-2523, D-2556). A failure is an assertion
    /// at the written type (D-2530).
    pub(super) fn refined_expr(
        &mut self,
        value: ExprId,
        refined: &Refined,
    ) -> Result<Option<Operand>, Ice> {
        let Some(op) = self.expr(value, false)? else {
            return Ok(None);
        };
        let ty = self.ty(value)?;
        let repr = self.repr_of(ty);
        let fail = Fail::Panic {
            word: "assertion failed",
            span: refined.span,
        };
        self.check_refined(op.clone(), repr, refined, fail)?;
        Ok(Some(op))
    }

    /// [`Self::check_refined`] without the guard, inside a check that
    /// already has it.
    pub(super) fn walk_refined(
        &mut self,
        value: Operand,
        repr: Repr,
        refined: &Refined,
        fail: Fail,
    ) -> Result<(), Ice> {
        let mut path = Vec::new();
        let at = Walk {
            root: &refined.root,
            fail,
            span: refined.span,
        };
        self.walk_shape(value, repr, &refined.shape, &mut path, at)
    }

    /// The refined aliases of the fields of `value`, a new value of its
    /// type in the check of its constructions, before the invariant
    /// (D-2555, D-2719): those of the constructor `value` was built with,
    /// in the order of its fields. A failure returns
    /// `invariant failed: <text>`.
    pub(super) fn check_fields(
        &mut self,
        value: Operand,
        fields: &[FieldRefined],
    ) -> Result<(), Ice> {
        let base = self.base_local(value)?;
        let mut ctors: Vec<DefId> = Vec::new();
        for field in fields {
            if !ctors.contains(&field.ctor) {
                ctors.push(field.ctor);
            }
        }
        for ctor in ctors {
            let desc = ctor_layout(ctor, &self.cx.defs)?;
            let skip = self.new_block()?;
            if !desc.only_ctor {
                let tag = self.define(
                    Repr::Int,
                    Rvalue::ReadTag {
                        base: Operand::Local(base),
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
                let walk = self.new_block()?;
                self.terminate(Terminator::Branch {
                    cond: Operand::Local(is),
                    then_: walk,
                    else_: skip,
                })?;
                self.switch_to(walk)?;
            }
            for field in fields.iter().filter(|f| f.ctor == ctor) {
                let repr = crate::lower::data::field_of(&desc, field.index)?.repr;
                let read = self.define(
                    repr,
                    Rvalue::Field {
                        base,
                        layout: desc.layout,
                        field: field.index,
                    },
                )?;
                self.walk_refined(
                    Operand::Local(read),
                    repr,
                    &field.refined,
                    Fail::Return {
                        word: "invariant failed",
                    },
                )?;
            }
            self.goto(skip, Vec::new())?;
            self.switch_to(skip)?;
        }
        Ok(())
    }

    /// The checks of `shape` on `value`, held in `repr`, whose path from
    /// the checked value is `path`.
    fn walk_shape(
        &mut self,
        value: Operand,
        repr: Repr,
        shape: &Refine,
        path: &mut Vec<Step>,
        at: Walk<'_>,
    ) -> Result<(), Ice> {
        match shape {
            Refine::Param(_) => Err(Ice::new(
                "a type parameter's shape at a place that checks a refined alias",
            )),
            Refine::Check { alias, inner } => {
                // The definition's checks first (D-2527).
                if let Some(inner) = inner {
                    self.walk_shape(value.clone(), repr, inner, path, at)?;
                }
                self.call_alias_check(value, repr, *alias, path, at)
            }
            Refine::List(inner) => {
                let list = self.as_value(value, repr)?;
                self.each(list, &mut |cx, i, elem| {
                    path.push(Step::Element(i));
                    cx.walk_shape(Operand::Local(elem), Repr::Value, inner, path, at)?;
                    path.pop();
                    Ok(())
                })
            }
            Refine::Set(inner) => {
                let set = self.as_value(value, repr)?;
                let items = self.call_rt(RuntimeFn::SetToList, vec![Operand::Local(set)])?;
                self.each(items, &mut |cx, _, member| {
                    path.push(Step::Member(member));
                    cx.walk_shape(Operand::Local(member), Repr::Value, inner, path, at)?;
                    path.pop();
                    Ok(())
                })
            }
            Refine::Map { key, value: of } => {
                let map = self.as_value(value, repr)?;
                let pairs = self.call_rt(RuntimeFn::MapToList, vec![Operand::Local(map)])?;
                self.each(pairs, &mut |cx, _, pair| {
                    let k = cx.define(
                        Repr::Value,
                        Rvalue::Field {
                            base: pair,
                            layout: LayoutRef::Tuple(2),
                            field: 0,
                        },
                    )?;
                    if let Some(key) = key {
                        path.push(Step::Key(k));
                        cx.walk_shape(Operand::Local(k), Repr::Value, key, path, at)?;
                        path.pop();
                    }
                    if let Some(of) = of {
                        let v = cx.define(
                            Repr::Value,
                            Rvalue::Field {
                                base: pair,
                                layout: LayoutRef::Tuple(2),
                                field: 1,
                            },
                        )?;
                        path.push(Step::ValueAt(k));
                        cx.walk_shape(Operand::Local(v), Repr::Value, of, path, at)?;
                        path.pop();
                    }
                    Ok(())
                })
            }
            Refine::Tuple(elems) => {
                let base = self.as_value(value, repr)?;
                let arity = u32::try_from(elems.len()).map_err(|_| Ice::new("a tuple too long"))?;
                for (i, elem) in (0_u32..).zip(elems.iter()) {
                    let Some(elem) = elem else { continue };
                    let field = self.define(
                        Repr::Value,
                        Rvalue::Field {
                            base,
                            layout: LayoutRef::Tuple(arity),
                            field: i,
                        },
                    )?;
                    path.push(Step::Text(format!("field {i}")));
                    self.walk_shape(Operand::Local(field), Repr::Value, elem, path, at)?;
                    path.pop();
                }
                Ok(())
            }
            Refine::Named { .. } => {
                let key = self.walk_fn(shape, at.span)?;
                let arg = self.to_repr(value, repr, Repr::Value, Ty::ERROR)?;
                let message = self.define_result(
                    Repr::Value,
                    Ty::STRING,
                    Rvalue::Call {
                        callee: Callee::Code(key),
                        args: vec![arg],
                    },
                )?;
                self.on_message(message, true, path, at)
            }
        }
    }

    /// Calls the check of the refined alias `alias` on `value`, held in
    /// `repr`, and fails as `at` says when it returns a message.
    fn call_alias_check(
        &mut self,
        value: Operand,
        repr: Repr,
        alias: DefId,
        path: &[Step],
        at: Walk<'_>,
    ) -> Result<(), Ice> {
        let check = self.alias_check(alias)?;
        self.cx.defs.replaced(check)?;
        let param = self
            .cx
            .defs
            .fn_sig(check)?
            .params
            .first()
            .map(|p| p.ty)
            .ok_or_else(|| Ice::new("a refined alias's check without its value"))?;
        let want = self.repr_of(param);
        let arg = self.to_repr(value, repr, want, param)?;
        let message = self.define_result(
            Repr::Value,
            Ty::STRING,
            Rvalue::Call {
                callee: Callee::Direct(check),
                args: vec![arg],
            },
        )?;
        self.on_message(message, false, path, at)
    }

    /// Goes on where `message`, what a check returned, is empty, and
    /// fails with it otherwise. `has_path` when the message already ends
    /// with a path inside the value, which a walk function returns.
    fn on_message(
        &mut self,
        message: Local,
        has_path: bool,
        path: &[Step],
        at: Walk<'_>,
    ) -> Result<(), Ice> {
        let empty = self.string_const("")?;
        let holds = self.call_rt(RuntimeFn::StrEq, vec![Operand::Local(message), empty])?;
        let pass = self.new_block()?;
        let fail = self.new_block()?;
        self.terminate(Terminator::Branch {
            cond: Operand::Local(holds),
            then_: pass,
            else_: fail,
        })?;
        self.switch_to(fail)?;
        let text = self.failure_text(message, has_path, path, at)?;
        match at.fail {
            Fail::Panic { span, .. } => {
                let loc = self.location_id(span)?;
                self.terminate(Terminator::Panic {
                    kind: PanicKind::Assert,
                    message: Some(Operand::Local(text)),
                    loc,
                })?;
            }
            Fail::Return { .. } | Fail::Walk => {
                self.terminate(Terminator::Return(Operand::Local(text)))?;
            }
        }
        self.switch_to(pass)
    }

    /// The message of a failure whose check returned `message` (module
    /// documentation).
    fn failure_text(
        &mut self,
        message: Local,
        has_path: bool,
        path: &[Step],
        at: Walk<'_>,
    ) -> Result<Local, Ice> {
        let capacity = Operand::Const(Const::Int(MESSAGE_CAPACITY));
        let mut acc = self.call_rt(RuntimeFn::StrWithCapacity, vec![capacity])?;
        let word = match at.fail {
            Fail::Panic { word, .. } | Fail::Return { word } => Some(word),
            Fail::Walk => None,
        };
        if let Some(word) = word {
            acc = self.append_text(acc, &format!("{word}: "))?;
        }
        acc = self.append(acc, Operand::Local(message))?;
        if !has_path && path.is_empty() {
            return Ok(acc);
        }
        let mut first = !has_path;
        if first {
            acc = self.append_text(acc, "\n value: ")?;
        }
        for step in path.iter().rev() {
            if !first {
                acc = self.append_text(acc, " of ")?;
            }
            first = false;
            acc = self.append_step(acc, step)?;
        }
        if word.is_some() {
            if !first {
                acc = self.append_text(acc, " of ")?;
            }
            acc = self.append_text(acc, at.root)?;
        }
        Ok(acc)
    }

    /// `acc` with the text of `step` appended.
    fn append_step(&mut self, acc: Local, step: &Step) -> Result<Local, Ice> {
        let (text, shown) = match step {
            Step::Element(i) => {
                let acc = self.append_text(acc, "element ")?;
                let shown = self.debug_text(Operand::Local(*i), Ty::INT)?;
                return self.append(acc, shown);
            }
            Step::Member(m) => ("member ", *m),
            Step::Key(k) => ("key ", *k),
            Step::ValueAt(k) => ("the value at key ", *k),
            Step::Text(text) => return self.append_text(acc, text),
        };
        let acc = self.append_text(acc, text)?;
        let shown = self.call_rt(RuntimeFn::Debug, vec![Operand::Local(shown)])?;
        self.append(acc, Operand::Local(shown))
    }

    /// Calls `body` with the index and each element of `list`, in order,
    /// in a loop; lowering goes on after the loop.
    fn each(
        &mut self,
        list: Local,
        body: &mut dyn FnMut(&mut Self, Local, Local) -> Result<(), Ice>,
    ) -> Result<(), Ice> {
        let len = self.call_rt(RuntimeFn::ListLength, vec![Operand::Local(list)])?;
        let header = self.new_block()?;
        let i = self.block_param(header, Repr::Int)?;
        self.goto(header, vec![Operand::Const(Const::Int(0))])?;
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
        let elem = self.call_rt(
            RuntimeFn::ListGet,
            vec![Operand::Local(list), Operand::Local(i)],
        )?;
        body(self, i, elem)?;
        let next = self.define(
            Repr::Int,
            Rvalue::Wrapping {
                op: ArithOp::Add,
                lhs: Operand::Local(i),
                rhs: Operand::Const(Const::Int(1)),
                repr: Repr::Int,
            },
        )?;
        self.goto(header, vec![Operand::Local(next)])?;
        self.switch_to(exit)
    }

    /// The function that walks a value of the named type of `shape`, a
    /// [`Refine::Named`]: one per shape and owner, made on first use
    /// (D-2722). It takes the value as a uniform word and returns `""`, or
    /// the message of the first check that fails with the path inside the
    /// value.
    fn walk_fn(&mut self, shape: &Refine, span: Span) -> Result<crate::ir::FnKey, Ice> {
        let Refine::Named { def, args } = shape else {
            return Err(Ice::new(
                "a walk function of a shape that is not a named type",
            ));
        };
        let owner = owner_of(self.b.key())?;
        if let Some(key) = self.pending.walk(owner, shape) {
            return Ok(key);
        }
        let key = self.pending.continuation_key(owner)?;
        self.pending.note_walk(owner, shape.clone(), key);
        let b = new_builder(key, span, self.cx, self.pending)?;
        let saved = std::mem::replace(&mut self.b, b);
        let site = self.site.take();
        let made = self.walk_fn_body(*def, args, span);
        let done = std::mem::replace(&mut self.b, saved);
        self.site = site;
        made?;
        self.pending.add_function(done.finish()?);
        Ok(key)
    }

    /// The body of [`Self::walk_fn`] for the type `def` whose type
    /// parameters check `args`: a switch on the value's constructor, and
    /// the walk of the fields of each that hold a type argument to check.
    fn walk_fn_body(&mut self, def: DefId, args: &[Option<Refine>], span: Span) -> Result<(), Ice> {
        let word = self.b.add_param(Repr::Value, None, None)?;
        let defs = self.cx.defs;
        let is_adt = |d: DefId| {
            matches!(
                defs.item(d).map(|item| &item.sig),
                Ok(ItemSig::Type(t)) if matches!(t.kind, TypeDefKind::Adt { .. })
            )
        };
        let mut walks = Vec::new();
        for desc in type_layouts(def, &self.cx.defs)? {
            let LayoutRef::Ctor(ctor) = desc.layout else {
                return Err(Ice::new(
                    "a constructor's layout that is not a constructor's",
                ));
            };
            let ItemSig::Ctor(sig) = &self.cx.defs.item(ctor)?.sig else {
                return Err(Ice::new("a constructor without its signature"));
            };
            let tys: Vec<Ty> = match &sig.fields {
                CtorFields::Unit => Vec::new(),
                CtorFields::Positional(tys) => tys.to_vec(),
                CtorFields::Named(fields) => fields.iter().map(|&(_, t)| t).collect(),
            };
            let mut fields = Vec::new();
            for (i, ty) in (0_u32..).zip(tys) {
                let Some(inner) = Refine::of_ty(&self.cx.defs.globals.types, ty, args, &is_adt)
                else {
                    continue;
                };
                let field = crate::lower::data::field_of(&desc, i)?;
                let name = field
                    .name
                    .as_deref()
                    .map_or_else(|| i.to_string(), str::to_owned);
                let step = format!("field {name} of {}", desc.ctor_name);
                fields.push((i, field.repr, step, inner));
            }
            if !fields.is_empty() {
                walks.push((desc, fields));
            }
        }
        let done = self.new_block()?;
        let only = walks.len() == 1 && walks.first().is_some_and(|(desc, _)| desc.only_ctor);
        let blocks = if only || walks.is_empty() {
            Vec::new()
        } else {
            let tag = self.define(
                Repr::Int,
                Rvalue::ReadTag {
                    base: Operand::Local(word),
                    ty: tag_type(def),
                },
            )?;
            let mut blocks = Vec::with_capacity(walks.len());
            let mut cases = Vec::with_capacity(walks.len());
            for (desc, _) in &walks {
                let block = self.new_block()?;
                blocks.push(block);
                cases.push((u64::from(desc.tag), block));
            }
            self.terminate(Terminator::Switch {
                on: Operand::Local(tag),
                cases,
                default: Some(done),
            })?;
            blocks
        };
        let at = Walk {
            root: "",
            fail: Fail::Walk,
            span,
        };
        for (n, (desc, fields)) in walks.iter().enumerate() {
            if let Some(&block) = blocks.get(n) {
                self.switch_to(block)?;
            }
            for (i, repr, step, inner) in fields {
                let read = self.define(
                    *repr,
                    Rvalue::Field {
                        base: word,
                        layout: desc.layout,
                        field: *i,
                    },
                )?;
                let mut path = vec![Step::Text(step.clone())];
                self.walk_shape(Operand::Local(read), *repr, inner, &mut path, at)?;
            }
            self.goto(done, Vec::new())?;
        }
        if walks.is_empty() {
            self.goto(done, Vec::new())?;
        }
        self.switch_to(done)?;
        let empty = self.string_const("")?;
        self.terminate(Terminator::Return(empty))
    }

    /// The check of the refined alias `alias`'s condition (D-2675).
    fn alias_check(&self, alias: DefId) -> Result<DefId, Ice> {
        let ItemSig::Alias(def) = &self.cx.defs.item(alias)?.sig else {
            return Err(Ice::new("a refined alias that is not an alias"));
        };
        let refinement = def
            .refinement
            .as_ref()
            .ok_or_else(|| Ice::new("a refined alias without its condition"))?;
        self.check_named(alias, refinement.check)
    }

    /// `value`, held in `repr`, as a local holding a uniform word.
    fn as_value(&mut self, value: Operand, repr: Repr) -> Result<Local, Ice> {
        let op = self.to_repr(value, repr, Repr::Value, Ty::ERROR)?;
        self.base_local(op)
    }

    /// The result of the runtime helper `func`, which has one.
    fn call_rt(&mut self, func: RuntimeFn, args: Vec<Operand>) -> Result<Local, Ice> {
        self.b
            .call_runtime(func, args)?
            .ok_or_else(|| Ice::new(format!("runtime helper {} has no result", func.name())))
    }
}

/// Where a walk is and what its failures do.
#[derive(Clone, Copy, Debug)]
struct Walk<'r> {
    /// What the path ends with: the checked value's name.
    root: &'r str,
    fail: Fail,
    /// The written type, for the walk functions' entry location.
    span: Span,
}

/// How a switch reads the constructor of a value of `def`.
fn tag_type(def: DefId) -> TagType {
    if def == builtin::OPTION {
        TagType::Option
    } else if def == builtin::RESULT {
        TagType::Result
    } else if def == builtin::ORDER {
        TagType::Order
    } else {
        TagType::Adt(def)
    }
}
