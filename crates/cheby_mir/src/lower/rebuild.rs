//! The rebuilding of a value of a recursive named type around the wrappers
//! of the function values in it (§4.4.3, D-2823, D-2840, D-2902).
//!
//! `lower/wrap.rs` builds a value again where it can by code in line: a
//! function value, a tuple, a `List` and a `Map`, and a value of a named type
//! by a function of its own. When the shape of a named type reaches itself
//! through its fields, that function is the loop of this module, which runs in
//! constant stack at any depth:
//!
//! - Its nodes are the shapes on the cycle, the named types and the `List`s,
//!   `Map`s and tuples of them between two of these.
//! - The work list holds items of three fields: a value, a task and the next
//!   item. The task is to visit a value of a node, or to build the value of a
//!   node again from the results of its parts.
//! - A visit of a value without a part on the cycle builds it at once and
//!   puts it on the list of results. A visit of another pushes the task that
//!   builds it, then a visit of each part, from the first to the last, so the
//!   last is visited first and the first part's result ends up on top.
//! - A build takes the results of its parts off the list, from the first
//!   part's, and puts its own there.
//! - The last item's task is to return the only result that is left.
//!
//! The parts of a value outside the cycle are built in line, by the calls
//! that `lower/wrap.rs` makes. The order of the visits cannot be observed,
//! since a wrapping calls no function of the program.

use cheby_diag::Span;
use cheby_iface::{CtorFields, DefId, Ice, ItemSig, REBUILD_SHAPES, Refine, Ty, TypeDefKind};

use crate::ir::{
    ArithOp, BlockId, CmpOp, Const, LayoutRef, Local, Operand, RuntimeFn, Rvalue, Terminator,
};
use crate::layout::{LayoutDesc, type_layouts};
use crate::lower::body::BodyCx;
use crate::lower::refine::tag_type;
use crate::repr::Repr;

/// An item of the work list: the value, the task as a boxed `Int`, and the
/// next item.
const ITEM: LayoutRef = LayoutRef::Tuple(3);
const VALUE: u32 = 0;
const TASK: u32 = 1;
const NEXT: u32 = 2;

/// An entry of the list of results: a value and the next entry.
const RESULT: LayoutRef = LayoutRef::Tuple(2);

/// The task of the last item.
const DONE: u64 = 0;

/// A constructor with a field to wrap.
pub(super) struct WrappedCtor {
    pub(super) desc: LayoutDesc,
    pub(super) tys: Vec<Ty>,
    /// What each field wraps.
    pub(super) shapes: Vec<Option<Refine>>,
}

/// What a build does with a part of a value.
pub(super) enum Part {
    /// Keeps it.
    Keep,
    /// Wraps it in line.
    Here(Refine),
    /// Takes it from the results: a value of a node, which a visit built.
    Later(usize),
}

/// A shape on the cycle.
enum Node {
    /// A `List` whose elements are of a node.
    List(usize),
    /// A `Map` whose values are of a node.
    Map(usize),
    Tuple(Vec<Part>),
    Named {
        def: DefId,
        ctors: Vec<(WrappedCtor, Vec<Part>)>,
    },
}

/// The locals of the item being handled.
#[derive(Clone, Copy)]
struct Here {
    /// The loop's head: `(work, results)`.
    header: BlockId,
    value: Local,
    /// The work list without this item.
    rest: Local,
    results: Local,
}

/// The named shapes that a value of `shape` holds where the wrapping of the
/// value meets them first: through `List`s, `Map`s and tuples, not inside a
/// named type or a function type.
fn outer_named(shape: &Refine, out: &mut Vec<Refine>) {
    match shape {
        Refine::Param(_) | Refine::Check { .. } | Refine::Fn(_) | Refine::Set(_) => {}
        Refine::Named { .. } => {
            if !out.contains(shape) {
                out.push(shape.clone());
            }
        }
        Refine::List(inner) => outer_named(inner, out),
        Refine::Map { value, .. } => {
            if let Some(value) = value {
                outer_named(value, out);
            }
        }
        Refine::Tuple(elems) => {
            for elem in elems.iter().flatten() {
                outer_named(elem, out);
            }
        }
    }
}

impl BodyCx<'_, '_> {
    /// The constructors of the named shape `shape` with a field to wrap, in
    /// tag order.
    pub(super) fn wrapped_ctors(&self, shape: &Refine) -> Result<Vec<WrappedCtor>, Ice> {
        let Refine::Named { def, args } = shape else {
            return Err(Ice::new("a rebuild of a shape that is not a named type"));
        };
        let defs = &self.cx.defs;
        let is_adt = |d: DefId| {
            matches!(
                defs.item(d).map(|item| &item.sig),
                Ok(ItemSig::Type(t)) if matches!(t.kind, TypeDefKind::Adt { .. })
            )
        };
        let mut out = Vec::new();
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
                out.push(WrappedCtor { desc, tys, shapes });
            }
        }
        Ok(out)
    }

    /// The named shapes on a cycle with the named shape `root`, `root` first:
    /// those that it reaches through its fields and that reach it. Empty
    /// when `root` does not reach itself. Looks at [`REBUILD_SHAPES`] shapes
    /// at most, so a type that grows through polymorphic recursion ends.
    pub(super) fn cycle_of(&self, root: &Refine) -> Result<Vec<Refine>, Ice> {
        let mut shapes = vec![root.clone()];
        let mut edges: Vec<Vec<usize>> = Vec::new();
        let mut at = 0_usize;
        while let Some(shape) = shapes.get(at).cloned() {
            at = at.saturating_add(1);
            let mut held = Vec::new();
            for ctor in self.wrapped_ctors(&shape)? {
                for field in ctor.shapes.iter().flatten() {
                    outer_named(field, &mut held);
                }
            }
            let mut to = Vec::with_capacity(held.len());
            for inner in held {
                if let Some(n) = shapes.iter().position(|s| *s == inner) {
                    to.push(n);
                } else if shapes.len() < REBUILD_SHAPES {
                    to.push(shapes.len());
                    shapes.push(inner);
                }
            }
            edges.push(to);
        }
        // The shapes that reach the root, back along the edges.
        let mut reaches = vec![false; shapes.len()];
        let mut stack = vec![0_usize];
        while let Some(n) = stack.pop() {
            for (from, to) in edges.iter().enumerate() {
                if to.contains(&n)
                    && let Some(seen) = reaches.get_mut(from)
                    && !*seen
                {
                    *seen = true;
                    stack.push(from);
                }
            }
        }
        if reaches.first() != Some(&true) {
            return Ok(Vec::new());
        }
        Ok(shapes
            .into_iter()
            .zip(reaches)
            .filter_map(|(shape, on)| on.then_some(shape))
            .collect())
    }

    /// The body of the function that builds a value of the first shape of
    /// `cycle` again ([`Self::cycle_of`]): the loop over the work list.
    pub(super) fn rebuild_loop(&mut self, cycle: &[Refine], span: Span) -> Result<(), Ice> {
        let root = cycle
            .first()
            .ok_or_else(|| Ice::new("a rebuilding loop without a shape"))?;
        let nodes = self.nodes(root, cycle)?;
        let given = self.b.add_param(Repr::Value, None, None)?;
        let header = self.new_block()?;
        let work = self.block_param(header, Repr::Value)?;
        let results = self.block_param(header, Repr::Value)?;
        let nil = || Operand::Const(Const::Nil);
        let last = self.work_item(nil(), DONE, nil())?;
        let first = self.work_item(Operand::Local(given), visit(0)?, last)?;
        self.goto(header, vec![first, nil()])?;
        self.switch_to(header)?;
        let value = self.tuple_field(work, ITEM, VALUE)?;
        let boxed = self.tuple_field(work, ITEM, TASK)?;
        let task = self.define(
            Repr::Int,
            Rvalue::Unbox {
                value: Operand::Local(boxed),
                to: Repr::Int,
            },
        )?;
        let rest = self.tuple_field(work, ITEM, NEXT)?;
        let here = Here {
            header,
            value,
            rest,
            results,
        };
        let done = self.new_block()?;
        let unknown = self.new_block()?;
        let mut cases = vec![(DONE, done)];
        let mut blocks = Vec::with_capacity(nodes.len());
        for n in 0..nodes.len() {
            let visits = self.new_block()?;
            let builds = self.new_block()?;
            cases.push((visit(n)?, visits));
            cases.push((build(n)?, builds));
            blocks.push((visits, builds));
        }
        self.terminate(Terminator::Switch {
            on: Operand::Local(task),
            cases,
            default: Some(unknown),
        })?;
        self.switch_to(unknown)?;
        self.terminate(Terminator::Unreachable)?;
        self.switch_to(done)?;
        let result = self.tuple_field(results, RESULT, 0)?;
        self.terminate(Terminator::Return(Operand::Local(result)))?;
        for (n, (node, (visits, builds))) in nodes.iter().zip(blocks).enumerate() {
            self.switch_to(visits)?;
            self.visit_node(n, node, here, span)?;
            self.switch_to(builds)?;
            self.build_node(node, here, span)?;
        }
        Ok(())
    }

    /// The nodes of the loop for `cycle`, that of `root` first.
    fn nodes(&self, root: &Refine, cycle: &[Refine]) -> Result<Vec<Node>, Ice> {
        let on_cycle = |shape: &Refine| {
            let mut held = Vec::new();
            outer_named(shape, &mut held);
            held.iter().any(|named| cycle.contains(named))
        };
        let mut shapes = vec![root.clone()];
        let mut place = |shape: &Refine| {
            if let Some(n) = shapes.iter().position(|s| s == shape) {
                (n, None)
            } else {
                shapes.push(shape.clone());
                (shapes.len().saturating_sub(1), Some(shape.clone()))
            }
        };
        let mut queue = std::collections::VecDeque::from([root.clone()]);
        let mut nodes = Vec::new();
        while let Some(shape) = queue.pop_front() {
            let mut later = |shape: &Refine| {
                let (n, new) = place(shape);
                queue.extend(new);
                n
            };
            let mut part = |shape: Option<&Refine>| match shape {
                None => Part::Keep,
                Some(shape) if on_cycle(shape) => Part::Later(later(shape)),
                Some(shape) => Part::Here(shape.clone()),
            };
            nodes.push(match &shape {
                Refine::List(inner) => Node::List(later(inner)),
                Refine::Map {
                    value: Some(value), ..
                } => Node::Map(later(value)),
                Refine::Tuple(elems) => {
                    Node::Tuple(elems.iter().map(|e| part(e.as_ref())).collect())
                }
                Refine::Named { def, .. } => {
                    let mut ctors = Vec::new();
                    for ctor in self.wrapped_ctors(&shape)? {
                        let parts = ctor.shapes.iter().map(|s| part(s.as_ref())).collect();
                        ctors.push((ctor, parts));
                    }
                    Node::Named { def: *def, ctors }
                }
                Refine::Param(_)
                | Refine::Check { .. }
                | Refine::Set(_)
                | Refine::Map { .. }
                | Refine::Fn(_) => {
                    return Err(Ice::new("a node of a rebuilding loop that holds no value"));
                }
            });
        }
        Ok(nodes)
    }

    /// The visit of a value of `node`, the node `n`, which ends with a jump
    /// to the loop's head.
    fn visit_node(&mut self, n: usize, node: &Node, here: Here, span: Span) -> Result<(), Ice> {
        let own = |cx: &mut Self| {
            cx.work_item(
                Operand::Local(here.value),
                build(n)?,
                Operand::Local(here.rest),
            )
        };
        let work = match node {
            Node::List(inner) => {
                let work = own(self)?;
                self.push_elements(here.value, None, *inner, work)?
            }
            Node::Map(inner) => {
                let work = own(self)?;
                let pairs = self.wrap_rt(RuntimeFn::MapToList, vec![Operand::Local(here.value)])?;
                self.push_elements(pairs, Some(1), *inner, work)?
            }
            Node::Tuple(parts) => {
                let mut work = own(self)?;
                let layout = tuple_layout(parts.len())?;
                for (i, part) in (0_u32..).zip(parts) {
                    let Part::Later(inner) = part else { continue };
                    let field = self.tuple_field(here.value, layout, i)?;
                    work = self.work_item(Operand::Local(field), visit(*inner)?, work)?;
                }
                work
            }
            Node::Named { def, ctors } => {
                let other = self.ctor_blocks(*def, ctors, here.value, |cx, ctor, parts| {
                    if !parts.iter().any(|p| matches!(p, Part::Later(_))) {
                        let results = &mut Operand::Local(here.results);
                        let built = cx.build_ctor(ctor, parts, here.value, results, span)?;
                        return cx.finish(built, results.clone(), here);
                    }
                    let mut work = own(cx)?;
                    for (i, part) in (0_u32..).zip(parts) {
                        let Part::Later(inner) = part else { continue };
                        let field = cx.ctor_field(ctor, here.value, i)?;
                        work = cx.work_item(field, visit(*inner)?, work)?;
                    }
                    cx.goto(here.header, vec![work, Operand::Local(here.results)])
                })?;
                let Some(other) = other else { return Ok(()) };
                // A constructor that holds nothing to wrap.
                self.switch_to(other)?;
                return self.finish(
                    Operand::Local(here.value),
                    Operand::Local(here.results),
                    here,
                );
            }
        };
        self.goto(here.header, vec![work, Operand::Local(here.results)])
    }

    /// The building of a value of `node` from the results of its parts, which
    /// ends with a jump to the loop's head.
    fn build_node(&mut self, node: &Node, here: Here, span: Span) -> Result<(), Ice> {
        let mut results = Operand::Local(here.results);
        let built = match node {
            Node::List(_) => {
                let (list, left) = self.pop_elements(here.value, results)?;
                results = left;
                Operand::Local(list)
            }
            Node::Map(_) => {
                let pairs = self.wrap_rt(RuntimeFn::MapToList, vec![Operand::Local(here.value)])?;
                let (values, left) = self.pop_elements(pairs, results)?;
                results = left;
                Operand::Local(self.wrap_rt(
                    RuntimeFn::MapWithValues,
                    vec![Operand::Local(here.value), Operand::Local(values)],
                )?)
            }
            Node::Tuple(parts) => {
                let layout = tuple_layout(parts.len())?;
                let mut fields = Vec::with_capacity(parts.len());
                for (i, part) in (0_u32..).zip(parts) {
                    fields.push(match part {
                        Part::Later(_) => self.pop_result(&mut results)?,
                        Part::Here(shape) => {
                            let field = self.tuple_field(here.value, layout, i)?;
                            self.wrap_part(Operand::Local(field), Repr::Value, shape, span)?
                        }
                        Part::Keep => Operand::Local(self.tuple_field(here.value, layout, i)?),
                    });
                }
                Operand::Local(self.define(Repr::Value, Rvalue::Alloc { layout, fields })?)
            }
            Node::Named { def, ctors } => {
                let other = self.ctor_blocks(*def, ctors, here.value, |cx, ctor, parts| {
                    if !parts.iter().any(|p| matches!(p, Part::Later(_))) {
                        // Its visit built it.
                        return cx.terminate(Terminator::Unreachable);
                    }
                    let results = &mut Operand::Local(here.results);
                    let built = cx.build_ctor(ctor, parts, here.value, results, span)?;
                    cx.finish(built, results.clone(), here)
                })?;
                if let Some(other) = other {
                    self.switch_to(other)?;
                    self.terminate(Terminator::Unreachable)?;
                }
                return Ok(());
            }
        };
        self.finish(built, results, here)
    }

    /// A block for each of `ctors`, constructors of the type `def`, in which
    /// `body` handles a value `value` of it and ends the block. Returns the
    /// block for the type's other constructors, which has no code yet;
    /// `None` when the type has no other.
    pub(super) fn ctor_blocks(
        &mut self,
        def: DefId,
        ctors: &[(WrappedCtor, Vec<Part>)],
        value: Local,
        mut body: impl FnMut(&mut Self, &WrappedCtor, &[Part]) -> Result<(), Ice>,
    ) -> Result<Option<BlockId>, Ice> {
        if let [(ctor, parts)] = ctors
            && ctor.desc.only_ctor
        {
            body(self, ctor, parts)?;
            return Ok(None);
        }
        let tag = self.define(
            Repr::Int,
            Rvalue::ReadTag {
                base: Operand::Local(value),
                ty: tag_type(def),
            },
        )?;
        let other = self.new_block()?;
        let mut cases = Vec::with_capacity(ctors.len());
        let mut blocks = Vec::with_capacity(ctors.len());
        for (ctor, _) in ctors {
            let block = self.new_block()?;
            cases.push((u64::from(ctor.desc.tag), block));
            blocks.push(block);
        }
        self.terminate(Terminator::Switch {
            on: Operand::Local(tag),
            cases,
            default: Some(other),
        })?;
        for ((ctor, parts), block) in ctors.iter().zip(blocks) {
            self.switch_to(block)?;
            body(self, ctor, parts)?;
        }
        Ok(Some(other))
    }

    /// The value `value` of `ctor` built again, with its parts on the cycle
    /// taken off `results`, from the first.
    pub(super) fn build_ctor(
        &mut self,
        ctor: &WrappedCtor,
        parts: &[Part],
        value: Local,
        results: &mut Operand,
        span: Span,
    ) -> Result<Operand, Ice> {
        let mut fields = Vec::with_capacity(parts.len());
        for (i, ((part, field), &ty)) in
            (0_u32..).zip(parts.iter().zip(&ctor.desc.fields).zip(&ctor.tys))
        {
            let word = match part {
                Part::Later(_) => self.pop_result(results)?,
                Part::Here(shape) => {
                    let word = self.ctor_field(ctor, value, i)?;
                    self.wrap_part(word, Repr::Value, shape, span)?
                }
                Part::Keep => {
                    fields.push(Operand::Local(self.define(
                        field.repr,
                        Rvalue::Field {
                            base: value,
                            layout: ctor.desc.layout,
                            field: i,
                        },
                    )?));
                    continue;
                }
            };
            fields.push(self.to_repr(word, Repr::Value, field.repr, ty)?);
        }
        self.alloc_ctor(&ctor.desc, fields)
    }

    /// Field `i` of `value`, a value of `ctor`, as a uniform word.
    fn ctor_field(&mut self, ctor: &WrappedCtor, value: Local, i: u32) -> Result<Operand, Ice> {
        let repr = crate::lower::data::field_of(&ctor.desc, i)?.repr;
        let read = self.define(
            repr,
            Rvalue::Field {
                base: value,
                layout: ctor.desc.layout,
                field: i,
            },
        )?;
        self.to_repr(Operand::Local(read), repr, Repr::Value, Ty::ERROR)
    }

    /// Puts `value` on `results` and goes on with the rest of the work.
    fn finish(&mut self, value: Operand, results: Operand, here: Here) -> Result<(), Ice> {
        let entry = self.define(
            Repr::Value,
            Rvalue::Alloc {
                layout: RESULT,
                fields: vec![value, results],
            },
        )?;
        self.goto(
            here.header,
            vec![Operand::Local(here.rest), Operand::Local(entry)],
        )
    }

    /// The value on top of `results`, which is then the list below it.
    fn pop_result(&mut self, results: &mut Operand) -> Result<Operand, Ice> {
        let top = self.base_local(results.clone())?;
        let value = self.tuple_field(top, RESULT, 0)?;
        *results = Operand::Local(self.tuple_field(top, RESULT, 1)?);
        Ok(Operand::Local(value))
    }

    /// `work` with a visit of node `inner` in front for each element of the
    /// `List` `elems`, or for field `field` of each, a pair, the last
    /// element's first.
    fn push_elements(
        &mut self,
        elems: Local,
        field: Option<u32>,
        inner: usize,
        work: Operand,
    ) -> Result<Operand, Ice> {
        let task = visit(inner)?;
        let [work] = self.each_index(elems, [work], |cx, i, [work]| {
            let elem = cx.wrap_rt(
                RuntimeFn::ListGet,
                vec![Operand::Local(elems), Operand::Local(i)],
            )?;
            let value = match field {
                Some(field) => cx.tuple_field(elem, LayoutRef::Tuple(2), field)?,
                None => elem,
            };
            Ok([cx.work_item(Operand::Local(value), task, Operand::Local(work))?])
        })?;
        Ok(Operand::Local(work))
    }

    /// A new `List` of as many values off `results` as `elems`, a `List`,
    /// has elements, and the results that are left.
    fn pop_elements(&mut self, elems: Local, results: Operand) -> Result<(Local, Operand), Ice> {
        let empty = Operand::Const(Const::EmptyList);
        let [list, left] = self.each_index(elems, [empty, results], |cx, _, [list, left]| {
            let mut left = Operand::Local(left);
            let value = cx.pop_result(&mut left)?;
            let pushed = cx.wrap_rt(RuntimeFn::ListPush, vec![Operand::Local(list), value])?;
            Ok([Operand::Local(pushed), left])
        })?;
        Ok((list, Operand::Local(left)))
    }

    /// A loop over the indexes of the `List` `elems`, from 0, whose `body`
    /// takes the index and the state and gives the next state; returns the
    /// last state.
    pub(super) fn each_index<const N: usize>(
        &mut self,
        elems: Local,
        start: [Operand; N],
        body: impl FnOnce(&mut Self, Local, [Local; N]) -> Result<[Operand; N], Ice>,
    ) -> Result<[Local; N], Ice> {
        let len = self.wrap_rt(RuntimeFn::ListLength, vec![Operand::Local(elems)])?;
        let header = self.new_block()?;
        let i = self.block_param(header, Repr::Int)?;
        let mut state = [i; N];
        for slot in &mut state {
            *slot = self.block_param(header, Repr::Value)?;
        }
        let mut args = vec![Operand::Const(Const::Int(0))];
        args.extend(start);
        self.goto(header, args)?;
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
        let next = body(self, i, state)?;
        let after = self.define(
            Repr::Int,
            Rvalue::Wrapping {
                op: ArithOp::Add,
                lhs: Operand::Local(i),
                rhs: Operand::Const(Const::Int(1)),
                repr: Repr::Int,
            },
        )?;
        let mut args = vec![Operand::Local(after)];
        args.extend(next);
        self.goto(header, args)?;
        self.switch_to(exit)?;
        Ok(state)
    }

    /// A new item of the work list, in front of `next`.
    fn work_item(&mut self, value: Operand, task: u64, next: Operand) -> Result<Operand, Ice> {
        let task = i64::try_from(task).map_err(|_| Ice::new("a rebuilding loop too large"))?;
        let task = self.to_repr(
            Operand::Const(Const::Int(task)),
            Repr::Int,
            Repr::Value,
            Ty::INT,
        )?;
        Ok(Operand::Local(self.define(
            Repr::Value,
            Rvalue::Alloc {
                layout: ITEM,
                fields: vec![value, task, next],
            },
        )?))
    }

    /// Field `field` of the tuple `base`.
    pub(super) fn tuple_field(
        &mut self,
        base: Local,
        layout: LayoutRef,
        field: u32,
    ) -> Result<Local, Ice> {
        self.define(
            Repr::Value,
            Rvalue::Field {
                base,
                layout,
                field,
            },
        )
    }
}

/// The layout of a tuple of `n` elements.
fn tuple_layout(n: usize) -> Result<LayoutRef, Ice> {
    u32::try_from(n)
        .map(LayoutRef::Tuple)
        .map_err(|_| Ice::new("a tuple too long"))
}

/// The task that visits a value of node `n`.
fn visit(n: usize) -> Result<u64, Ice> {
    task(n, 1)
}

/// The task that builds a value of node `n`.
fn build(n: usize) -> Result<u64, Ice> {
    task(n, 2)
}

fn task(n: usize, kind: u64) -> Result<u64, Ice> {
    u64::try_from(n)
        .ok()
        .and_then(|n| n.checked_mul(2)?.checked_add(kind))
        .ok_or_else(|| Ice::new("a rebuilding loop too large"))
}
