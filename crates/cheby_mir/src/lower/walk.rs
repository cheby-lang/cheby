//! The walk of a value of a named type whose type arguments hold refined
//! aliases (§4.4.3, D-2524, D-2720, D-2721, D-2768).
//!
//! A walk is one function per shape and owner, made on first use, that
//! takes the value as a uniform word and returns `""`, or the message of the
//! first check that fails with the path inside the value. It is a loop over
//! a work list on the heap, so it runs in constant stack at any depth:
//!
//! - Each item of the list is a tuple of seven fields: the value, the node
//!   of the [`WalkPlan`] that describes it, the descriptions that fill the
//!   node's type parameters, the step of the path that led to it and what
//!   the step shows, the item it was found in, and the next item.
//! - The plan's nodes are built once, when the function is made, in terms
//!   of the type parameters of the named type around them. A description is
//!   a pair of a node and the descriptions of its own parameters: the walk
//!   builds the descriptions of a named value's fields from its own when it
//!   reaches the value, and a field that passes the type's parameters on as
//!   they are, as a recursive type's does, shares them. So a type that grows
//!   through polymorphic recursion, such as a field `Nested<List<T>>` of
//!   `Nested<T>`, is walked to any depth, and a walk of a recursive type
//!   allocates only its items.
//! - A node pushes what it holds from the last to the first, so the loop
//!   pops them in D-2720's order: a `List`'s elements from the first, a
//!   tuple's and a constructor's fields in order, a `Map`'s key before the
//!   value at it, and the definition of a refined alias before its own
//!   condition (D-2527).
//! - A failure follows the items from the one that failed out to the first
//!   and writes the step of each, which gives D-2721's path.

use cheby_diag::Span;
use cheby_iface::{
    CtorFields, DefId, Ice, ItemSig, PlanCtor, PlanNode, PlanPart, Refine, Ty, TypeDefKind,
    WalkPlan,
};

use crate::ir::{
    ArithOp, BlockId, Callee, CmpOp, Const, FnKey, LayoutRef, Local, Operand, RuntimeFn, Rvalue,
    Terminator,
};
use crate::layout::{LayoutDesc, type_layouts};
use crate::lower::body::{BodyCx, new_builder};
use crate::lower::closure::owner_of;
use crate::lower::refine::tag_type;
use crate::repr::Repr;

/// An item of the work list: a tuple of [`ITEM_FIELDS`] fields.
const ITEM_FIELDS: u32 = 7;
const ITEM: LayoutRef = LayoutRef::Tuple(ITEM_FIELDS);
/// The value the item describes.
const VALUE: u32 = 0;
/// The node of the plan that describes it, a boxed `Int`.
const NODE: u32 = 1;
/// The descriptions of the node's type parameters, a `List`.
const ENV: u32 = 2;
/// The kind of the step that led to it, a boxed `Int`.
const KIND: u32 = 3;
/// What the step shows: an index, a member, a key or a text.
const DATA: u32 = 4;
/// The item it was found in.
const PARENT: u32 = 5;
/// The next item of the list.
const NEXT: u32 = 6;

/// A description of a shape: a pair of a node and its parameters'.
const DESC: LayoutRef = LayoutRef::Tuple(2);

/// The kinds of step (D-2721): none, for the item the walk starts with.
const ROOT: u8 = 0;
/// No step: a refined alias's definition or condition.
const SAME: u8 = 1;
const ELEMENT: u8 = 2;
const MEMBER: u8 = 3;
const KEY: u8 = 4;
const VALUE_AT: u8 = 5;
/// A field: `field 1` of a tuple or `field <name> of <Ctor>`.
const TEXT: u8 = 6;

/// The capacity a failure's message starts with.
const MESSAGE_CAPACITY: i64 = 96;

/// The locals of the item being handled.
#[derive(Clone, Copy)]
struct Here {
    /// The loop's head: `(list, count)`.
    header: BlockId,
    item: Local,
    value: Local,
    env: Local,
    /// The list without this item, and its length.
    rest: Local,
    count: Local,
}

/// What a part of a value checks, as the walk finds it: a node as a boxed
/// `Int`, and the descriptions of its parameters.
#[derive(Clone)]
struct Desc {
    node: Operand,
    env: Operand,
}

impl BodyCx<'_, '_> {
    /// The function that walks a value of the named type of `shape`, a
    /// [`Refine::Named`]: one per shape and owner, made on first use
    /// (D-2768).
    pub(super) fn walk_fn(&mut self, shape: &Refine, span: Span) -> Result<FnKey, Ice> {
        if !matches!(shape, Refine::Named { .. }) {
            return Err(Ice::new(
                "a walk function of a shape that is not a named type",
            ));
        }
        let owner = owner_of(self.b.key())?;
        if let Some(key) = self.pending.walk(owner, shape) {
            return Ok(key);
        }
        let key = self.pending.continuation_key(owner)?;
        self.pending.note_walk(owner, shape.clone(), key);
        let defs = &self.cx.defs;
        let is_adt = |d: DefId| {
            matches!(
                defs.item(d).map(|item| &item.sig),
                Ok(ItemSig::Type(t)) if matches!(t.kind, TypeDefKind::Adt { .. })
            )
        };
        let mut ctors = |def: DefId| -> Result<Vec<(DefId, Vec<Ty>)>, Ice> {
            let mut out = Vec::new();
            for desc in type_layouts(def, defs)? {
                let LayoutRef::Ctor(ctor) = desc.layout else {
                    return Err(Ice::new(
                        "a constructor's layout that is not a constructor's",
                    ));
                };
                let ItemSig::Ctor(sig) = &defs.item(ctor)?.sig else {
                    return Err(Ice::new("a constructor without its signature"));
                };
                let tys = match &sig.fields {
                    CtorFields::Unit => Vec::new(),
                    CtorFields::Positional(tys) => tys.to_vec(),
                    CtorFields::Named(fields) => fields.iter().map(|&(_, t)| t).collect(),
                };
                out.push((ctor, tys));
            }
            Ok(out)
        };
        let (plan, start) = WalkPlan::build(shape, &defs.globals.types, &mut ctors, &is_adt)?;
        let b = new_builder(key, span, self.cx, self.pending)?;
        let saved = std::mem::replace(&mut self.b, b);
        let site = self.site.take();
        let made = self.walk_body(&plan, start);
        let done = std::mem::replace(&mut self.b, saved);
        self.site = site;
        made?;
        self.pending.add_function(done.finish()?);
        Ok(key)
    }

    /// The body of [`Self::walk_fn`]: the loop over the work list, which
    /// starts with the parameter described by `start`.
    fn walk_body(&mut self, plan: &WalkPlan, start: PlanPart) -> Result<(), Ice> {
        let word = self.b.add_param(Repr::Value, None, None)?;
        let PlanPart::Node(root) = start else {
            return Err(Ice::new("a walk that starts at a type parameter"));
        };
        let header = self.new_block()?;
        let list = self.block_param(header, Repr::Value)?;
        let count = self.block_param(header, Repr::Int)?;
        let nil = Operand::Const(Const::Nil);
        let first = Desc {
            node: self.node_word(root)?,
            env: Operand::Const(Const::EmptyList),
        };
        let first = self.new_item(
            Operand::Local(word),
            &first,
            ROOT,
            nil.clone(),
            nil.clone(),
            nil,
        )?;
        self.goto(
            header,
            vec![Operand::Local(first), Operand::Const(Const::Int(1))],
        )?;
        self.switch_to(header)?;
        let more = self.define(
            Repr::Bool,
            Rvalue::Compare {
                op: CmpOp::Gt,
                lhs: Operand::Local(count),
                rhs: Operand::Const(Const::Int(0)),
                repr: Repr::Int,
            },
        )?;
        let pop = self.new_block()?;
        let done = self.new_block()?;
        self.terminate(Terminator::Branch {
            cond: Operand::Local(more),
            then_: pop,
            else_: done,
        })?;
        self.switch_to(pop)?;
        let value = self.item_field(list, VALUE)?;
        let node_word = self.item_field(list, NODE)?;
        let node = self.define(
            Repr::Int,
            Rvalue::Unbox {
                value: Operand::Local(node_word),
                to: Repr::Int,
            },
        )?;
        let env = self.item_field(list, ENV)?;
        let rest = self.item_field(list, NEXT)?;
        let left = self.add(count, -1)?;
        let here = Here {
            header,
            item: list,
            value,
            env,
            rest,
            count: left,
        };
        let mut cases = Vec::with_capacity(plan.nodes.len());
        let mut blocks = Vec::with_capacity(plan.nodes.len());
        for id in 0..plan.nodes.len() {
            let block = self.new_block()?;
            let id = u64::try_from(id).map_err(|_| Ice::new("a walk plan too large"))?;
            cases.push((id, block));
            blocks.push(block);
        }
        let unknown = self.new_block()?;
        self.terminate(Terminator::Switch {
            on: Operand::Local(node),
            cases,
            default: Some(unknown),
        })?;
        self.switch_to(unknown)?;
        self.terminate(Terminator::Unreachable)?;
        for (node, block) in plan.nodes.iter().zip(blocks) {
            self.switch_to(block)?;
            self.walk_node(node, here)?;
        }
        self.switch_to(done)?;
        let empty = self.string_const("")?;
        self.terminate(Terminator::Return(empty))
    }

    /// The handling of an item that `node` describes, which ends with a
    /// jump to the loop's head or the return of a failure.
    #[expect(clippy::too_many_lines, reason = "one arm per kind of node")]
    fn walk_node(&mut self, node: &PlanNode, here: Here) -> Result<(), Ice> {
        let nil = || Operand::Const(Const::Nil);
        let mut list = Operand::Local(here.rest);
        let mut count = here.count;
        let value = Operand::Local(here.value);
        match node {
            PlanNode::Alias(alias) => return self.walk_alias(*alias, here),
            PlanNode::Check { alias, inner } => {
                // The definition's checks first, then the condition: pushed
                // in the other order.
                let desc = Desc {
                    node: self.node_word(*alias)?,
                    env: Operand::Local(here.env),
                };
                (list, count) = self.push(list, count, value.clone(), &desc, SAME, nil(), here)?;
                if let Some(inner) = inner {
                    let desc = self.part_desc(*inner, here.env)?;
                    (list, count) = self.push(list, count, value, &desc, SAME, nil(), here)?;
                }
            }
            PlanNode::List(part) => {
                let desc = self.part_desc(*part, here.env)?;
                (list, count) =
                    self.push_each(here.value, list, count, &mut |cx, i, elem, list, count| {
                        let index =
                            cx.to_repr(Operand::Local(i), Repr::Int, Repr::Value, Ty::INT)?;
                        cx.push(
                            list,
                            count,
                            Operand::Local(elem),
                            &desc,
                            ELEMENT,
                            index,
                            here,
                        )
                    })?;
            }
            PlanNode::Set(part) => {
                let desc = self.part_desc(*part, here.env)?;
                let members = self.rt(RuntimeFn::SetToList, vec![value])?;
                (list, count) =
                    self.push_each(members, list, count, &mut |cx, _, member, list, count| {
                        let m = Operand::Local(member);
                        cx.push(list, count, m.clone(), &desc, MEMBER, m, here)
                    })?;
            }
            PlanNode::Map { key, value: of } => {
                let key = key.map(|k| self.part_desc(k, here.env)).transpose()?;
                let of = of.map(|v| self.part_desc(v, here.env)).transpose()?;
                let pairs = self.rt(RuntimeFn::MapToList, vec![value])?;
                (list, count) =
                    self.push_each(pairs, list, count, &mut |cx, _, pair, list, count| {
                        let k = cx.define(
                            Repr::Value,
                            Rvalue::Field {
                                base: pair,
                                layout: LayoutRef::Tuple(2),
                                field: 0,
                            },
                        )?;
                        let (mut list, mut count) = (list, count);
                        // The value at the key, then the key: popped key
                        // first.
                        if let Some(of) = &of {
                            let v = cx.define(
                                Repr::Value,
                                Rvalue::Field {
                                    base: pair,
                                    layout: LayoutRef::Tuple(2),
                                    field: 1,
                                },
                            )?;
                            let k = Operand::Local(k);
                            (list, count) =
                                cx.push(list, count, Operand::Local(v), of, VALUE_AT, k, here)?;
                        }
                        if let Some(key) = &key {
                            let k = Operand::Local(k);
                            (list, count) = cx.push(list, count, k.clone(), key, KEY, k, here)?;
                        }
                        Ok((list, count))
                    })?;
            }
            PlanNode::Tuple(elems) => {
                let arity = u32::try_from(elems.len()).map_err(|_| Ice::new("a tuple too long"))?;
                for (i, elem) in (0..arity).zip(elems.iter()).rev() {
                    let Some(part) = elem else { continue };
                    let desc = self.part_desc(*part, here.env)?;
                    let field = self.define(
                        Repr::Value,
                        Rvalue::Field {
                            base: here.value,
                            layout: LayoutRef::Tuple(arity),
                            field: i,
                        },
                    )?;
                    let text = self.string_const(&format!("field {i}"))?;
                    (list, count) =
                        self.push(list, count, Operand::Local(field), &desc, TEXT, text, here)?;
                }
            }
            PlanNode::Named { def, args, ctors } => {
                return self.walk_named(*def, args, ctors, here);
            }
        }
        self.goto(here.header, vec![list, Operand::Local(count)])
    }

    /// A value of the named type `def` whose type parameters check
    /// `args`: the descriptions of the parameters for its fields, then the
    /// fields of its constructor that hold them, pushed from the last.
    fn walk_named(
        &mut self,
        def: DefId,
        args: &[Option<PlanPart>],
        ctors: &[PlanCtor],
        here: Here,
    ) -> Result<(), Ice> {
        let layouts = type_layouts(def, &self.cx.defs)?;
        let walked: Vec<(&PlanCtor, &LayoutDesc)> = ctors
            .iter()
            .filter(|c| !c.fields.is_empty())
            .map(|c| {
                layouts
                    .iter()
                    .find(|d| d.layout == LayoutRef::Ctor(c.ctor))
                    .map(|d| (c, d))
                    .ok_or_else(|| Ice::new("a walked constructor without its layout"))
            })
            .collect::<Result<_, Ice>>()?;
        let skip = || Operand::Local(here.rest);
        if walked.is_empty() {
            return self.goto(here.header, vec![skip(), Operand::Local(here.count)]);
        }
        let env = self.field_env(args, here.env)?;
        let only = walked.len() == 1 && walked.first().is_some_and(|(_, d)| d.only_ctor);
        let blocks = if only {
            Vec::new()
        } else {
            let tag = self.define(
                Repr::Int,
                Rvalue::ReadTag {
                    base: Operand::Local(here.value),
                    ty: tag_type(def),
                },
            )?;
            let other = self.new_block()?;
            let mut blocks = Vec::with_capacity(walked.len());
            let mut cases = Vec::with_capacity(walked.len());
            for (_, desc) in &walked {
                let block = self.new_block()?;
                blocks.push(block);
                cases.push((u64::from(desc.tag), block));
            }
            self.terminate(Terminator::Switch {
                on: Operand::Local(tag),
                cases,
                default: Some(other),
            })?;
            self.switch_to(other)?;
            self.goto(here.header, vec![skip(), Operand::Local(here.count)])?;
            blocks
        };
        for (n, (ctor, desc)) in walked.iter().enumerate() {
            if let Some(&block) = blocks.get(n) {
                self.switch_to(block)?;
            }
            let mut list = skip();
            let mut count = here.count;
            for &(i, part) in ctor.fields.iter().rev() {
                let field = crate::lower::data::field_of(desc, i)?;
                let repr = field.repr;
                let name = field
                    .name
                    .as_deref()
                    .map_or_else(|| i.to_string(), str::to_owned);
                let read = self.define(
                    repr,
                    Rvalue::Field {
                        base: here.value,
                        layout: desc.layout,
                        field: i,
                    },
                )?;
                let word = self.to_repr(Operand::Local(read), repr, Repr::Value, Ty::ERROR)?;
                let part_desc = self.part_desc(part, env)?;
                let text = self.string_const(&format!("field {name} of {}", desc.ctor_name))?;
                (list, count) = self.push(list, count, word, &part_desc, TEXT, text, here)?;
            }
            self.goto(here.header, vec![list, Operand::Local(count)])?;
        }
        Ok(())
    }

    /// The descriptions of the type parameters of a named type whose
    /// arguments check `args`, in the descriptions `env` of the type
    /// around it: `env` itself when each argument is the parameter in its
    /// own place or checks nothing, as a recursive type's field is.
    fn field_env(&mut self, args: &[Option<PlanPart>], env: Local) -> Result<Local, Ice> {
        let same = (0_u32..).zip(args).all(|(i, arg)| match arg {
            None => true,
            Some(PlanPart::Param(j)) => *j == i,
            Some(PlanPart::Node(_)) => false,
        });
        if same {
            return Ok(env);
        }
        let mut list = self.define(Repr::Value, Rvalue::Use(Operand::Const(Const::EmptyList)))?;
        for arg in args {
            let elem = match arg {
                None => Operand::Const(Const::Nil),
                Some(PlanPart::Param(k)) => {
                    let at = Operand::Const(Const::Int(i64::from(*k)));
                    Operand::Local(self.rt(RuntimeFn::ListGet, vec![Operand::Local(env), at])?)
                }
                Some(PlanPart::Node(n)) => {
                    let node = self.node_word(*n)?;
                    Operand::Local(self.define(
                        Repr::Value,
                        Rvalue::Alloc {
                            layout: DESC,
                            fields: vec![node, Operand::Local(env)],
                        },
                    )?)
                }
            };
            list = self.rt(RuntimeFn::ListPush, vec![Operand::Local(list), elem])?;
        }
        Ok(list)
    }

    /// What `part` describes, in the descriptions `env`.
    fn part_desc(&mut self, part: PlanPart, env: Local) -> Result<Desc, Ice> {
        Ok(match part {
            PlanPart::Node(n) => Desc {
                node: self.node_word(n)?,
                env: Operand::Local(env),
            },
            PlanPart::Param(k) => {
                let desc = self.rt(
                    RuntimeFn::ListGet,
                    vec![
                        Operand::Local(env),
                        Operand::Const(Const::Int(i64::from(k))),
                    ],
                )?;
                let field = |cx: &mut Self, field| {
                    cx.define(
                        Repr::Value,
                        Rvalue::Field {
                            base: desc,
                            layout: DESC,
                            field,
                        },
                    )
                };
                Desc {
                    node: Operand::Local(field(self, 0)?),
                    env: Operand::Local(field(self, 1)?),
                }
            }
        })
    }

    /// The check of the condition of the refined alias `alias` on the
    /// item's value: on to the next item when it holds, else the return of
    /// its message with the path.
    fn walk_alias(&mut self, alias: DefId, here: Here) -> Result<(), Ice> {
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
        let arg = self.to_repr(Operand::Local(here.value), Repr::Value, want, param)?;
        let message = self.define_result(
            Repr::Value,
            Ty::STRING,
            Rvalue::Call {
                callee: Callee::Direct(check),
                args: vec![arg],
            },
        )?;
        let empty = self.string_const("")?;
        let holds = self.rt(RuntimeFn::StrEq, vec![Operand::Local(message), empty])?;
        let pass = self.new_block()?;
        let fail = self.new_block()?;
        self.terminate(Terminator::Branch {
            cond: Operand::Local(holds),
            then_: pass,
            else_: fail,
        })?;
        self.switch_to(pass)?;
        self.goto(
            here.header,
            vec![Operand::Local(here.rest), Operand::Local(here.count)],
        )?;
        self.switch_to(fail)?;
        self.walk_failure(message, here.item)
    }

    /// Returns `message` with the path from `item`, the item whose check
    /// failed, out to the first item (D-2721).
    #[expect(clippy::too_many_lines, reason = "one arm per kind of step")]
    fn walk_failure(&mut self, message: Local, item: Local) -> Result<(), Ice> {
        let capacity = Operand::Const(Const::Int(MESSAGE_CAPACITY));
        let acc = self.rt(RuntimeFn::StrWithCapacity, vec![capacity])?;
        let acc = self.append(acc, Operand::Local(message))?;
        let step = self.new_block()?;
        let cur = self.block_param(step, Repr::Value)?;
        let text = self.block_param(step, Repr::Value)?;
        let first = self.block_param(step, Repr::Bool)?;
        self.goto(
            step,
            vec![
                Operand::Local(item),
                Operand::Local(acc),
                Operand::Const(Const::Bool(true)),
            ],
        )?;
        self.switch_to(step)?;
        let kind_word = self.item_field(cur, KIND)?;
        let kind = self.define(
            Repr::Int,
            Rvalue::Unbox {
                value: Operand::Local(kind_word),
                to: Repr::Int,
            },
        )?;
        let parent = self.item_field(cur, PARENT)?;
        let finish = self.new_block()?;
        let same = self.new_block()?;
        let shown = self.new_block()?;
        self.terminate(Terminator::Switch {
            on: Operand::Local(kind),
            cases: vec![(u64::from(ROOT), finish), (u64::from(SAME), same)],
            default: Some(shown),
        })?;
        self.switch_to(finish)?;
        self.terminate(Terminator::Return(Operand::Local(text)))?;
        self.switch_to(same)?;
        self.goto(
            step,
            vec![
                Operand::Local(parent),
                Operand::Local(text),
                Operand::Local(first),
            ],
        )?;
        // The separator: ` value: ` on a line of its own before the first
        // step, ` of ` before the others.
        self.switch_to(shown)?;
        let opening = self.new_block()?;
        let between = self.new_block()?;
        let joined = self.new_block()?;
        let acc = self.block_param(joined, Repr::Value)?;
        self.terminate(Terminator::Branch {
            cond: Operand::Local(first),
            then_: opening,
            else_: between,
        })?;
        for (block, sep) in [(opening, "\n value: "), (between, " of ")] {
            self.switch_to(block)?;
            let with = self.append_text(text, sep)?;
            self.goto(joined, vec![Operand::Local(with)])?;
        }
        self.switch_to(joined)?;
        let data = self.item_field(cur, DATA)?;
        let next = self.new_block()?;
        let after = self.block_param(next, Repr::Value)?;
        let kinds = [
            (ELEMENT, "element "),
            (MEMBER, "member "),
            (KEY, "key "),
            (VALUE_AT, "the value at key "),
            (TEXT, ""),
        ];
        let mut cases = Vec::with_capacity(kinds.len());
        let mut blocks = Vec::with_capacity(kinds.len());
        for (kind, _) in kinds {
            let block = self.new_block()?;
            cases.push((u64::from(kind), block));
            blocks.push(block);
        }
        let unknown = self.new_block()?;
        self.terminate(Terminator::Switch {
            on: Operand::Local(kind),
            cases,
            default: Some(unknown),
        })?;
        self.switch_to(unknown)?;
        self.terminate(Terminator::Unreachable)?;
        for ((kind, prefix), block) in kinds.into_iter().zip(blocks) {
            self.switch_to(block)?;
            let with = if kind == TEXT {
                self.append(acc, Operand::Local(data))?
            } else {
                let with = self.append_text(acc, prefix)?;
                let shown = self.rt(RuntimeFn::Debug, vec![Operand::Local(data)])?;
                self.append(with, Operand::Local(shown))?
            };
            self.goto(next, vec![Operand::Local(with)])?;
        }
        self.switch_to(next)?;
        self.goto(
            step,
            vec![
                Operand::Local(parent),
                Operand::Local(after),
                Operand::Const(Const::Bool(false)),
            ],
        )
    }

    /// Pushes, from the last to the first, what `body` pushes for each
    /// element of `elems`, a `List`, with its index; returns the list and
    /// its length.
    #[expect(
        clippy::type_complexity,
        reason = "the body takes the index, the element, the list and its length"
    )]
    fn push_each(
        &mut self,
        elems: Local,
        list: Operand,
        count: Local,
        body: &mut dyn FnMut(
            &mut Self,
            Local,
            Local,
            Operand,
            Local,
        ) -> Result<(Operand, Local), Ice>,
    ) -> Result<(Operand, Local), Ice> {
        let len = self.rt(RuntimeFn::ListLength, vec![Operand::Local(elems)])?;
        let final_index = self.add(len, -1)?;
        let header = self.new_block()?;
        let i = self.block_param(header, Repr::Int)?;
        let acc = self.block_param(header, Repr::Value)?;
        let n = self.block_param(header, Repr::Int)?;
        self.goto(
            header,
            vec![Operand::Local(final_index), list, Operand::Local(count)],
        )?;
        self.switch_to(header)?;
        let more = self.define(
            Repr::Bool,
            Rvalue::Compare {
                op: CmpOp::Ge,
                lhs: Operand::Local(i),
                rhs: Operand::Const(Const::Int(0)),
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
        let elem = self.rt(
            RuntimeFn::ListGet,
            vec![Operand::Local(elems), Operand::Local(i)],
        )?;
        let (pushed, total) = body(self, i, elem, Operand::Local(acc), n)?;
        let prev = self.add(i, -1)?;
        self.goto(
            header,
            vec![Operand::Local(prev), pushed, Operand::Local(total)],
        )?;
        self.switch_to(exit)?;
        Ok((Operand::Local(acc), n))
    }

    /// `list` with a new item in front, and its new length `count + 1`.
    #[expect(clippy::too_many_arguments, reason = "an item's fields")]
    fn push(
        &mut self,
        list: Operand,
        count: Local,
        value: Operand,
        desc: &Desc,
        kind: u8,
        data: Operand,
        here: Here,
    ) -> Result<(Operand, Local), Ice> {
        let item = self.new_item(value, desc, kind, data, Operand::Local(here.item), list)?;
        let count = self.add(count, 1)?;
        Ok((Operand::Local(item), count))
    }

    /// A new item of the work list.
    fn new_item(
        &mut self,
        value: Operand,
        desc: &Desc,
        kind: u8,
        data: Operand,
        parent: Operand,
        next: Operand,
    ) -> Result<Local, Ice> {
        let kind = Operand::Const(Const::Int(i64::from(kind)));
        let kind = self.to_repr(kind, Repr::Int, Repr::Value, Ty::INT)?;
        self.define(
            Repr::Value,
            Rvalue::Alloc {
                layout: ITEM,
                fields: vec![
                    value,
                    desc.node.clone(),
                    desc.env.clone(),
                    kind,
                    data,
                    parent,
                    next,
                ],
            },
        )
    }

    /// The number of node `n` as a uniform word.
    fn node_word(&mut self, n: u32) -> Result<Operand, Ice> {
        self.to_repr(
            Operand::Const(Const::Int(i64::from(n))),
            Repr::Int,
            Repr::Value,
            Ty::INT,
        )
    }

    /// Field `field` of the item `item`.
    fn item_field(&mut self, item: Local, field: u32) -> Result<Local, Ice> {
        self.define(
            Repr::Value,
            Rvalue::Field {
                base: item,
                layout: ITEM,
                field,
            },
        )
    }

    /// `n + by`, an `Int`.
    fn add(&mut self, n: Local, by: i64) -> Result<Local, Ice> {
        self.define(
            Repr::Int,
            Rvalue::Wrapping {
                op: ArithOp::Add,
                lhs: Operand::Local(n),
                rhs: Operand::Const(Const::Int(by)),
                repr: Repr::Int,
            },
        )
    }

    /// The result of the runtime helper `func`, which has one.
    fn rt(&mut self, func: RuntimeFn, args: Vec<Operand>) -> Result<Local, Ice> {
        self.b
            .call_runtime(func, args)?
            .ok_or_else(|| Ice::new(format!("runtime helper {} has no result", func.name())))
    }
}
