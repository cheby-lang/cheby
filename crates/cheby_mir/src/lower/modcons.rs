//! Calls modulo cons (§5.15.4, D-2244 to D-2249).
//!
//! A self call that is the part evaluated last of a constructor, a tuple,
//! a record update or a list literal's last spread, in tail position or
//! in such a position itself, is a call modulo cons. A function that has
//! one gets a clone, [`FnKey::ModCons`], that continues it by destination
//! passing (D-2248):
//!
//! - [`scan`] finds the containers on a path from the body's tail to a
//!   call modulo cons, and those calls, before the body is lowered.
//! - Lowering a container in tail position evaluates its other parts,
//!   then lowers its last part, the hole, with a [`Frame`] that remembers
//!   them. A value that reaches the hole builds the container as usual.
//! - A call modulo cons evaluates its arguments, then builds the
//!   containers around it from the innermost out, the innermost with the
//!   static `Nil` in its hole ([`Rvalue::HoleAddr`] takes the hole's
//!   address), and jumps to the clone with the value built so far and
//!   that address. For a list the clone takes the list built so far
//!   instead, and the call appends what comes before the spread.
//! - The clone is the body lowered again, with the value built so far and
//!   the hole as leading parameters. A value that reaches its tail fills
//!   the hole ([`Rvalue::StoreHole`]), or is appended to the list, and the
//!   clone returns the value built so far. A tail call of another function
//!   there is a call whose result fills the hole (D-2247), and a self tail
//!   call a jump with the same value and hole.
//! - A container of a type with an invariant that a call modulo cons
//!   builds in place is checked once the outermost call's value is
//!   complete, from the innermost value out (D-2717, D-2730). Each such
//!   call pushes those containers on the pending list, which the clone
//!   takes after the hole and passes on, and the clone's tail checks the
//!   list's values from the last pushed to the first. A container that
//!   gets a value in its hole is checked when it is built. A function
//!   whose containers have no invariant has no pending list.
//!
//! The clone reuses the closures and local functions that lowering the
//! function made, so each is lowered once and keeps its number.

use cheby_diag::Span;
use cheby_iface::{DefId, Ice, Ty};
use cheby_resolve::LocalId;
use cheby_types::thir::{
    self, Callee as ThirCallee, Check, ExprId, ExprKind, ListItem, UpdateField,
};
use rustc_hash::FxHashSet;

use crate::ir::{
    ArithOp, Callee, CmpOp, Const, FnKey, LayoutRef, Local, Operand, RuntimeFn, Rvalue, Stmt,
    Terminator,
};
use crate::layout::{LayoutDesc, ctor_layout};
use crate::lower::body::BodyCx;
use crate::lower::data::field_of;
use crate::lower::split::TUPLE_INIT_THRESHOLD;
use crate::repr::Repr;

/// The function whose self calls are looked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Target {
    /// A top-level function.
    Item(DefId),
    /// A local function, by its local (§5.8).
    Local(LocalId),
}

/// What the containers of a function's calls modulo cons build.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    /// Constructors, tuples and record updates: the clone takes the hole's
    /// address.
    Objects,
    /// Lists: the clone takes the list built so far.
    List,
}

/// The calls modulo cons of a body and the containers around them.
#[derive(Debug)]
pub(super) struct Sites {
    kind: Kind,
    /// The containers on a path from the body's tail to a call modulo
    /// cons.
    containers: FxHashSet<ExprId>,
    /// The containers whose type has an invariant, in the order the walk
    /// met them: a container's index here is its tag on the pending list
    /// (D-2717).
    checked: Vec<ExprId>,
}

/// Finds the calls modulo cons of `target` in its body `body`, whose
/// value is `value` (D-2245, D-2246). `None` when there is none.
///
/// # Errors
///
/// An [`Ice`] for an expression missing from `body`, or for a function
/// whose containers build both lists and objects, which types rule out.
pub(super) fn scan(
    body: &thir::Body,
    value: ExprId,
    target: Target,
    has_invariant: &dyn Fn(&thir::Expr) -> bool,
) -> Result<Option<Sites>, Ice> {
    let (found, order) = walk(body, value, target)?;
    if found.is_empty() {
        return Ok(None);
    }
    let mut sites = Sites {
        kind: Kind::Objects,
        containers: FxHashSet::default(),
        checked: Vec::new(),
    };
    let mut kinds = (false, false);
    // A container leads to a call when its hole does: the hole is a call
    // found, a container that leads to one, or a block or `case` whose
    // tails do. The walk met every container after the containers around
    // it, so one pass from the last marks the innermost first.
    let mut leads = found;
    for &(container, hole, kind) in order.iter().rev() {
        if reaches(body, hole, &leads)? {
            sites.containers.insert(container);
            leads.insert(container);
            match kind {
                Kind::Objects => kinds.0 = true,
                Kind::List => kinds.1 = true,
            }
        }
    }
    sites.kind = match kinds {
        (true, false) => Kind::Objects,
        (false, true) => Kind::List,
        (true, true) => {
            return Err(Ice::new(
                "calls modulo cons inside both lists and objects of one function",
            ));
        }
        (false, false) => return Ok(None),
    };
    // A construction of a type with an invariant is a container too, and
    // is checked once the value is complete (D-2717), unless it is proved
    // (D-2536).
    for &(container, _, _) in &order {
        if sites.containers.contains(&container) {
            let e = body
                .expr(container)
                .ok_or_else(|| Ice::new(format!("no THIR expression {container:?}")))?;
            if has_invariant(e) && !body.is_proved(Check::Construction(container)) {
                sites.checked.push(container);
            }
        }
    }
    Ok(Some(sites))
}

/// A container met by [`walk`], its hole, and what it builds.
type Met = (ExprId, ExprId, Kind);

/// Walks the tail positions of `value` and the holes of the containers
/// there: the self calls of `target` in a hole, and the containers, each
/// after the containers around it.
fn walk(
    body: &thir::Body,
    value: ExprId,
    target: Target,
) -> Result<(FxHashSet<ExprId>, Vec<Met>), Ice> {
    // Each entry: an expression and whether it is in a hole.
    let mut work: Vec<(ExprId, bool)> = vec![(value, false)];
    let mut found: FxHashSet<ExprId> = FxHashSet::default();
    let mut order: Vec<Met> = Vec::new();
    while let Some((id, in_hole)) = work.pop() {
        let e = body
            .expr(id)
            .ok_or_else(|| Ice::new(format!("no THIR expression {id:?}")))?;
        match &e.kind {
            ExprKind::Block { tail: Some(t), .. } => work.push((*t, in_hole)),
            // A body's contract: its value is the body's (D-2622).
            ExprKind::Contracted { body: inner, .. } => work.push((*inner, in_hole)),
            ExprKind::Case { arms, .. } => {
                for arm in arms {
                    work.push((arm.body, in_hole));
                }
            }
            ExprKind::Call { callee, args } => {
                if in_hole && is_self_call(body, callee, target)? {
                    found.insert(id);
                } else if let ThirCallee::Ctor { .. } = callee
                    && let Some(&last) = args.last()
                {
                    order.push((id, last, Kind::Objects));
                    work.push((last, true));
                }
            }
            ExprKind::Record { fields, .. } => {
                if let Some(&(_, last)) = fields.last() {
                    order.push((id, last, Kind::Objects));
                    work.push((last, true));
                }
            }
            ExprKind::RecordUpdate { fields, .. } => {
                if let Some(last) = fields.last() {
                    order.push((id, last.value, Kind::Objects));
                    work.push((last.value, true));
                }
            }
            ExprKind::Tuple(elems) => {
                if let Some(&last) = elems.last() {
                    order.push((id, last, Kind::Objects));
                    work.push((last, true));
                }
            }
            ExprKind::List { items } => {
                if let Some(ListItem::Spread(last)) = items.last() {
                    order.push((id, *last, Kind::List));
                    work.push((*last, true));
                }
            }
            // No other expression holds a hole or a tail of its own. A
            // variant added to THIR later is no container (D-554).
            ExprKind::Block { tail: None, .. }
            | ExprKind::Lit(_)
            | ExprKind::Local(_)
            | ExprKind::Ctor { .. }
            | ExprKind::FnRef { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::SelfRef { .. }
            | ExprKind::Field { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Not(_)
            | ExprKind::Neg { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Panic { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Error
            | _ => {}
        }
    }
    Ok((found, order))
}

/// Whether the tails of `id`, through blocks and `case` arms, reach one
/// of `leads`.
fn reaches(body: &thir::Body, id: ExprId, leads: &FxHashSet<ExprId>) -> Result<bool, Ice> {
    let mut work = vec![id];
    while let Some(id) = work.pop() {
        if leads.contains(&id) {
            return Ok(true);
        }
        let e = body
            .expr(id)
            .ok_or_else(|| Ice::new(format!("no THIR expression {id:?}")))?;
        match &e.kind {
            ExprKind::Block { tail: Some(t), .. } => work.push(*t),
            ExprKind::Contracted { body: inner, .. } => work.push(*inner),
            ExprKind::Case { arms, .. } => work.extend(arms.iter().map(|a| a.body)),
            ExprKind::Block { tail: None, .. }
            | ExprKind::Lit(_)
            | ExprKind::Local(_)
            | ExprKind::Ctor { .. }
            | ExprKind::Call { .. }
            | ExprKind::FnRef { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::SelfRef { .. }
            | ExprKind::Field { .. }
            | ExprKind::Record { .. }
            | ExprKind::RecordUpdate { .. }
            | ExprKind::Tuple(_)
            | ExprKind::List { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Not(_)
            | ExprKind::Neg { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Panic { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Error
            | _ => {}
        }
    }
    Ok(false)
}

/// Whether `callee` calls `target` itself (D-2246).
fn is_self_call(body: &thir::Body, callee: &ThirCallee, target: Target) -> Result<bool, Ice> {
    Ok(match (callee, target) {
        (ThirCallee::Fn { def, .. }, Target::Item(own)) => *def == own,
        (ThirCallee::Value(c), Target::Local(own)) => {
            let e = body
                .expr(*c)
                .ok_or_else(|| Ice::new(format!("no THIR expression {c:?}")))?;
            matches!(e.kind, ExprKind::SelfRef { local } if local == own)
        }
        _ => false,
    })
}

/// The state of lowering a function that has calls modulo cons, or its
/// clone.
pub(super) struct ModCons<'a> {
    sites: Sites,
    target: Target,
    /// The clone's key.
    key: FnKey,
    /// In the clone: the value built so far and the hole.
    clone: Option<CloneParams>,
    /// The containers around the expression being lowered, outermost
    /// first, while their hole is lowered.
    frames: Vec<Open<'a>>,
}

/// A container whose hole is being lowered.
#[derive(Clone)]
struct Open<'a> {
    frame: Frame<'a>,
    /// The site of the object it builds (D-852).
    span: Span,
    /// Its tag on the pending list, when its type has an invariant
    /// (D-2717).
    tag: Option<u32>,
}

/// The leading parameters of the clone.
#[derive(Clone, Copy)]
struct CloneParams {
    /// The value built so far, owned: the outermost object, or the list.
    root: Local,
    /// The address of the hole ([`Repr::U64`]), for objects.
    hole: Option<Local>,
    /// The pending list: the objects built in place whose invariant is
    /// checked once the value is complete, each followed by its tag when
    /// the function has more than one such container (D-2717, D-2730).
    pending: Option<Local>,
}

/// A container whose hole is being lowered: its other parts, already
/// evaluated.
#[derive(Clone)]
enum Frame<'a> {
    /// A constructor: its fields in declaration order, in their fields'
    /// representations, with `Nil` at `hole`.
    Ctor {
        desc: LayoutDesc,
        fields: Vec<Operand>,
        hole: u32,
        hole_ty: Ty,
    },
    /// A tuple of up to [`TUPLE_INIT_THRESHOLD`] elements, with `Nil` in
    /// its last field.
    Tuple { fields: Vec<Operand> },
    /// A larger tuple, allocated and filled but for its last field
    /// (D-720).
    Filled { obj: Local, arity: u32 },
    /// A record update of `base`: its values but the last, in written
    /// order.
    Update {
        base: Local,
        fields: &'a [UpdateField],
        values: Vec<(Operand, Ty)>,
        hole_ty: Ty,
        want: Repr,
        span: Span,
    },
    /// A list literal: the list its items before the spread built, and
    /// the elements held for the spread (D-1763).
    List {
        acc: Option<Operand>,
        held: Vec<Operand>,
    },
}

impl ModCons<'_> {
    /// The state of lowering `target`'s function, whose clone is `key`.
    pub(super) const fn new(sites: Sites, target: Target, key: FnKey) -> Self {
        Self {
            sites,
            target,
            key,
            clone: None,
            frames: Vec::new(),
        }
    }

    /// The state of lowering the clone, with the same sites; taken once
    /// the function is lowered, when no frame is left.
    pub(super) fn into_clone<'b>(self) -> ModCons<'b> {
        ModCons {
            sites: self.sites,
            target: self.target,
            key: self.key,
            clone: None,
            frames: Vec::new(),
        }
    }

    /// Whether the clone takes the hole's address.
    pub(super) const fn takes_hole(&self) -> bool {
        matches!(self.sites.kind, Kind::Objects)
    }

    /// Whether the clone takes a pending list (D-2717).
    const fn takes_pending(&self) -> bool {
        !self.sites.checked.is_empty()
    }

    /// Whether an entry of the pending list is a value and its tag, rather
    /// than the value alone.
    const fn tagged(&self) -> bool {
        self.sites.checked.len() > 1
    }

    /// The tag of the container `id` on the pending list.
    fn tag_of(&self, id: ExprId) -> Result<Option<u32>, Ice> {
        self.sites
            .checked
            .iter()
            .position(|&c| c == id)
            .map(count)
            .transpose()
    }

    /// Whether the function is a top-level one, whose self calls hand on the
    /// packages of its bounds.
    pub(super) const fn is_of_item(&self) -> bool {
        matches!(self.target, Target::Item(_))
    }

    /// Whether this is the clone.
    pub(super) const fn is_clone(&self) -> bool {
        self.clone.is_some()
    }

    /// The clone's key.
    pub(super) const fn key(&self) -> FnKey {
        self.key
    }
}

impl<'a> BodyCx<'a, '_> {
    /// Whether an expression in tail position (`tail`) leaves the function
    /// directly, as a tail call or a return: in tail position, in a Cheby
    /// function, outside any hole, and not in a clone, whose tail fills the
    /// hole (D-2247).
    pub(super) fn tail_exit(&self, tail: bool) -> bool {
        tail && self.b.abi() == crate::ir::Abi::Cheby
            && self
                .mc
                .as_ref()
                .is_none_or(|m| m.frames.is_empty() && m.clone.is_none())
    }

    /// Adds the clone's leading parameters: the value built so far, then
    /// the hole's address for objects, then the pending list when a
    /// container has an invariant (D-2717).
    pub(super) fn add_clone_params(&mut self) -> Result<(), Ice> {
        let Some((takes_hole, takes_pending)) = self
            .mc
            .as_ref()
            .map(|m| (m.takes_hole(), m.takes_pending()))
        else {
            return Err(Ice::new("clone parameters outside a clone"));
        };
        let root = self.b.add_param(Repr::Value, None, None)?;
        let hole = if takes_hole {
            Some(self.b.add_param(Repr::U64, None, None)?)
        } else {
            None
        };
        let pending = if takes_pending {
            Some(self.b.add_param(Repr::Value, None, None)?)
        } else {
            None
        };
        if let Some(m) = self.mc.as_mut() {
            m.clone = Some(CloneParams {
                root,
                hole,
                pending,
            });
        }
        Ok(())
    }

    /// In the clone, ends it with `value`, the uniform value that reached
    /// its tail: stored in the hole, or appended to the list, and the value
    /// built so far returned. `false` outside a clone.
    pub(super) fn clone_return(&mut self, value: Operand) -> Result<bool, Ice> {
        let Some(params) = self.mc.as_ref().and_then(|m| m.clone) else {
            return Ok(false);
        };
        let result = match params.hole {
            Some(hole) => {
                self.emit(Stmt::Eval(Rvalue::StoreHole {
                    hole: Operand::Local(hole),
                    value,
                }))?;
                // The value is complete: the objects built in place are
                // checked from the innermost out (D-2717).
                if let Some(pending) = params.pending {
                    self.check_pending(pending)?;
                }
                Operand::Local(params.root)
            }
            None => self.list_op(RuntimeFn::ListAppend, Operand::Local(params.root), value)?,
        };
        // The value is finished: the clone wraps it (D-2820, D-3072), and that
        // of a function with `ensures` clauses checks it once (D-2625).
        let result = self.wrap_return(result)?;
        self.check_ensures_word(&result)?;
        self.terminate(Terminator::Return(result))?;
        Ok(true)
    }

    /// Checks the invariant of each object on the pending list `list`,
    /// from the last pushed, the innermost, to the first, the outermost
    /// (D-2717): a loop over the list that reads an entry's tag when the
    /// function has more than one checked container, and makes the check of
    /// that container's construction, which panics there. The list is
    /// released after the loop.
    fn check_pending(&mut self, list: Local) -> Result<(), Ice> {
        let Some(m) = self.mc.as_ref() else {
            return Err(Ice::new(
                "a pending list outside a function with calls modulo cons",
            ));
        };
        let (checked, tagged) = (m.sites.checked.clone(), m.tagged());
        let mut sites = Vec::with_capacity(checked.len());
        for id in checked {
            let e = self.expr_data(id)?;
            sites.push((id, e.ty, e.span));
        }
        let length = self.define(
            Repr::Int,
            Rvalue::CallRuntime {
                func: RuntimeFn::ListLength,
                args: vec![Operand::Local(list)],
            },
        )?;
        let header = self.new_block()?;
        let at = self.block_param(header, Repr::Int)?;
        let step = self.new_block()?;
        let done = self.new_block()?;
        self.goto(header, vec![Operand::Local(length)])?;
        self.switch_to(header)?;
        let more = self.define(
            Repr::Bool,
            Rvalue::Compare {
                op: CmpOp::Gt,
                lhs: Operand::Local(at),
                rhs: Operand::Const(Const::Int(0)),
                repr: Repr::Int,
            },
        )?;
        self.terminate(Terminator::Branch {
            cond: Operand::Local(more),
            then_: step,
            else_: done,
        })?;
        self.switch_to(step)?;
        // A million checks skipped inside a check still let the fiber
        // yield, be cancelled or miss its deadline.
        self.b.call_runtime(RuntimeFn::LoopCheck, Vec::new())?;
        let mut next = self.minus_one(at)?;
        let tag = if tagged {
            let word = self.list_entry(list, next)?;
            next = self.minus_one(next)?;
            Some(self.define(
                Repr::Int,
                Rvalue::Unbox {
                    value: Operand::Local(word),
                    to: Repr::Int,
                },
            )?)
        } else {
            None
        };
        let value = Operand::Local(self.list_entry(list, next)?);
        let final_site = sites.len().saturating_sub(1);
        for (k, &(built, ty, span)) in sites.iter().enumerate() {
            let other = match tag {
                Some(tag) if k < final_site => {
                    let this = self.new_block()?;
                    let other = self.new_block()?;
                    let is = self.define(
                        Repr::Bool,
                        Rvalue::Compare {
                            op: CmpOp::Eq,
                            lhs: Operand::Local(tag),
                            rhs: Operand::Const(Const::Int(i64::try_from(k).map_err(|_| {
                                Ice::new("too many containers of calls modulo cons")
                            })?)),
                            repr: Repr::Int,
                        },
                    )?;
                    self.terminate(Terminator::Branch {
                        cond: Operand::Local(is),
                        then_: this,
                        else_: other,
                    })?;
                    self.switch_to(this)?;
                    Some(other)
                }
                Some(_) | None => None,
            };
            self.check_invariant(&value, built, ty, span)?;
            self.goto(header, vec![Operand::Local(next)])?;
            if let Some(other) = other {
                self.switch_to(other)?;
            }
        }
        self.switch_to(done)
    }

    /// `at - 1`, an index of the pending list.
    fn minus_one(&mut self, at: Local) -> Result<Local, Ice> {
        self.define(
            Repr::Int,
            Rvalue::Wrapping {
                op: ArithOp::Sub,
                lhs: Operand::Local(at),
                rhs: Operand::Const(Const::Int(1)),
                repr: Repr::Int,
            },
        )
    }

    /// The entry `at` of the pending list `list`, owned.
    fn list_entry(&mut self, list: Local, at: Local) -> Result<Local, Ice> {
        self.define(
            Repr::Value,
            Rvalue::CallRuntime {
                func: RuntimeFn::ListGet,
                args: vec![Operand::Local(list), Operand::Local(at)],
            },
        )
    }

    /// Whether the expression `id`, in tail position, is a container on a
    /// path to a call modulo cons.
    pub(super) fn is_mod_cons_container(&self, id: ExprId, tail: bool) -> bool {
        tail && self
            .mc
            .as_ref()
            .is_some_and(|m| m.sites.containers.contains(&id))
    }

    /// Whether a call of `def` in tail position (`tail`) is a self call
    /// that continues modulo cons: in a hole, or anywhere in the clone.
    pub(super) fn mod_cons_item_call(&self, def: DefId, tail: bool) -> bool {
        self.mod_cons_call_here(Target::Item(def), tail)
    }

    /// Whether a call of the function value `callee` in tail position is a
    /// self call of the local function that continues modulo cons.
    pub(super) fn mod_cons_value_call(&self, callee: ExprId, tail: bool) -> Result<bool, Ice> {
        let Some(Target::Local(own)) = self.mc.as_ref().map(|m| m.target) else {
            return Ok(false);
        };
        let e = self.expr_data(callee)?;
        Ok(
            matches!(e.kind, ExprKind::SelfRef { local } if local == own)
                && self.mod_cons_call_here(Target::Local(own), tail),
        )
    }

    fn mod_cons_call_here(&self, target: Target, tail: bool) -> bool {
        tail && self.b.abi() == crate::ir::Abi::Cheby
            && self
                .mc
                .as_ref()
                .is_some_and(|m| m.target == target && (!m.frames.is_empty() || m.clone.is_some()))
    }

    /// A self call in tail position that continues modulo cons, with its
    /// arguments evaluated: `this`, a local function's `self`, then `args`
    /// as the function takes them. In a hole it builds the containers
    /// around it and jumps to the clone; in the clone outside a hole it
    /// jumps with the same value and hole (D-2248).
    pub(super) fn mod_cons_call(
        &mut self,
        this: Option<Operand>,
        args: Vec<Operand>,
    ) -> Result<Option<Operand>, Ice> {
        let Some(m) = self.mc.as_ref() else {
            return Err(Ice::new("a call modulo cons outside its function"));
        };
        let (key, kind, frames, clone) = (m.key, m.sites.kind, m.frames.clone(), m.clone);
        let (takes_pending, tagged) = (m.takes_pending(), m.tagged());
        let mut lead = Vec::with_capacity(args.len().saturating_add(4));
        match kind {
            Kind::Objects => {
                // The objects built here whose invariant waits for the
                // value to be complete, innermost first (D-2717).
                let mut built: Vec<(Operand, u32)> = Vec::new();
                let (root, hole) = if let Some((inner, outer)) = frames.split_last() {
                    let (mut obj, hole) =
                        self.at_site(inner.span, |cx| cx.build_hole(&inner.frame))?;
                    built.extend(inner.tag.map(|tag| (obj.clone(), tag)));
                    for open in outer.iter().rev() {
                        obj = self.at_site(open.span, |cx| cx.build_with(&open.frame, obj))?;
                        built.extend(open.tag.map(|tag| (obj.clone(), tag)));
                    }
                    match clone {
                        Some(CloneParams {
                            root,
                            hole: Some(at),
                            ..
                        }) => {
                            self.emit(Stmt::Eval(Rvalue::StoreHole {
                                hole: Operand::Local(at),
                                value: obj,
                            }))?;
                            (Operand::Local(root), hole)
                        }
                        Some(CloneParams { hole: None, .. }) => {
                            return Err(Ice::new("a clone of objects without its hole"));
                        }
                        None => (obj, hole),
                    }
                } else {
                    let Some(CloneParams {
                        root,
                        hole: Some(hole),
                        ..
                    }) = clone
                    else {
                        return Err(Ice::new("a self jump modulo cons outside the clone"));
                    };
                    (Operand::Local(root), hole)
                };
                lead.push(root);
                lead.push(Operand::Local(hole));
                if takes_pending {
                    let mut list = match clone {
                        Some(CloneParams {
                            pending: Some(list),
                            ..
                        }) => Operand::Local(list),
                        Some(CloneParams { pending: None, .. }) => {
                            return Err(Ice::new("a clone of checked objects without its list"));
                        }
                        None => Operand::Const(Const::EmptyList),
                    };
                    // Outermost first, so the last pushed is the innermost.
                    for (obj, tag) in built.into_iter().rev() {
                        list = self.list_op(RuntimeFn::ListPush, list, obj)?;
                        if tagged {
                            let tag = self
                                .to_uniform(Operand::Const(Const::Int(i64::from(tag))), Ty::INT)?;
                            list = self.list_op(RuntimeFn::ListPush, list, tag)?;
                        }
                    }
                    lead.push(list);
                }
            }
            Kind::List => {
                let mut acc = match clone {
                    Some(params) => Operand::Local(params.root),
                    None => Operand::Const(Const::EmptyList),
                };
                for open in &frames {
                    let Frame::List { acc: prefix, held } = &open.frame else {
                        return Err(Ice::new("an object around a list's hole"));
                    };
                    if let Some(prefix) = prefix {
                        acc = if acc == Operand::Const(Const::EmptyList) {
                            prefix.clone()
                        } else {
                            self.list_op(RuntimeFn::ListAppend, acc, prefix.clone())?
                        };
                    }
                    for elem in held {
                        acc = self.list_op(RuntimeFn::ListPush, acc, elem.clone())?;
                    }
                }
                lead.push(acc);
            }
        }
        lead.extend(this);
        lead.extend(args);
        // A function with `ensures` clauses hands the clone the outermost
        // call's arguments, which the clone checks the finished value
        // against (D-2625).
        lead.extend(self.carried_args());
        self.terminate(Terminator::TailCall {
            callee: Callee::Code(key),
            args: lead,
        })?;
        Ok(None)
    }

    /// Lowers the container `id` in tail position, on a path to a call
    /// modulo cons: its other parts, then its hole with a frame for them.
    pub(super) fn mod_cons_container(
        &mut self,
        id: ExprId,
        e: &'a thir::Expr,
        span: Span,
    ) -> Result<Option<Operand>, Ice> {
        let framed = match &e.kind {
            ExprKind::Call {
                callee: ThirCallee::Ctor { ctor, .. },
                args,
            } => self.ctor_frame(*ctor, args, span)?,
            ExprKind::Record { ctor, fields, .. } => self.record_frame(*ctor, fields, span)?,
            ExprKind::Tuple(elems) => self.tuple_frame(elems, span)?,
            ExprKind::RecordUpdate { base, fields } => {
                self.update_frame(*base, fields, self.repr_of(e.ty), span)?
            }
            ExprKind::List { items } => {
                let Some(ListItem::Spread(hole)) = items.last() else {
                    return Err(Ice::new(
                        "a list literal without a last spread around a hole",
                    ));
                };
                self.list_prefix(items, span)?
                    .map(|(acc, held)| (Frame::List { acc, held }, *hole))
            }
            ExprKind::Lit(_)
            | ExprKind::Local(_)
            | ExprKind::Ctor { .. }
            | ExprKind::Call { .. }
            | ExprKind::Block { .. }
            | ExprKind::FnRef { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::SelfRef { .. }
            | ExprKind::Case { .. }
            | ExprKind::Field { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Not(_)
            | ExprKind::Neg { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Panic { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Error
            | _ => {
                return Err(Ice::new(format!(
                    "an expression that is no container around a hole at {span:?} ({id:?})"
                )));
            }
        };
        let Some((frame, hole)) = framed else {
            return Ok(None);
        };
        let tag = match self.mc.as_ref() {
            Some(m) => m.tag_of(id)?,
            None => None,
        };
        self.mc_frames()?.push(Open { frame, span, tag });
        let value = self.expr(hole, true);
        let open = self
            .mc_frames()?
            .pop()
            .ok_or_else(|| Ice::new("a hole's frame went missing"))?;
        let Some(value) = value? else {
            return Ok(None);
        };
        let value = self.at_site(span, |cx| cx.build_with(&open.frame, value))?;
        // Built with the value of its hole, not in place: checked now, as a
        // construction is (D-2335).
        if open.tag.is_some() {
            self.check_invariant(&value, id, e.ty, span)?;
        }
        Ok(Some(value))
    }

    /// Runs `f` with `span` as the site [`BodyCx::define`] records, so an
    /// object a frame builds is located at its container, not at the
    /// expression lowered last (D-852).
    fn at_site<T>(
        &mut self,
        span: Span,
        f: impl FnOnce(&mut Self) -> Result<T, Ice>,
    ) -> Result<T, Ice> {
        let outer = self.site.replace(span);
        let result = f(self);
        self.site = outer;
        result
    }

    /// The frame of a constructor call around its last argument, `hole`,
    /// with the other arguments evaluated in order; `None` when one
    /// diverged.
    fn ctor_frame(
        &mut self,
        ctor: DefId,
        args: &[ExprId],
        span: Span,
    ) -> Result<Option<(Frame<'a>, ExprId)>, Ice> {
        let desc = ctor_layout(ctor, &self.cx.defs)?;
        let Some((&hole, before)) = args.split_last() else {
            return Err(Ice::new(
                "a constructor call without arguments around a hole",
            ));
        };
        if desc.fields.len() != args.len() {
            return Err(Ice::new(format!(
                "constructor `{}` with {} arguments for {} fields at {span:?}",
                desc.name,
                args.len(),
                desc.fields.len()
            )));
        }
        let mut fields = Vec::with_capacity(args.len());
        for (&arg, field) in before.iter().zip(&desc.fields) {
            let Some(op) = self.expr_as(arg, field.repr)? else {
                return Ok(None);
            };
            fields.push(op);
        }
        fields.push(Operand::Const(Const::Nil));
        let frame = Frame::Ctor {
            desc,
            fields,
            hole: count(before.len())?,
            hole_ty: self.ty(hole)?,
        };
        Ok(Some((frame, hole)))
    }

    /// The frame of a record around the field written last, with the
    /// others evaluated in written order; `None` when one diverged.
    fn record_frame(
        &mut self,
        ctor: DefId,
        written: &[(u32, ExprId)],
        span: Span,
    ) -> Result<Option<(Frame<'a>, ExprId)>, Ice> {
        let desc = ctor_layout(ctor, &self.cx.defs)?;
        let Some((&(index, hole), before)) = written.split_last() else {
            return Err(Ice::new("a record without fields around a hole"));
        };
        let mut slots: Vec<Option<Operand>> = vec![None; desc.fields.len()];
        for &(at, value) in before {
            let repr = field_of(&desc, at)?.repr;
            let Some(op) = self.expr_as(value, repr)? else {
                return Ok(None);
            };
            *slot(&mut slots, at)? = Some(op);
        }
        *slot(&mut slots, index)? = Some(Operand::Const(Const::Nil));
        let fields = slots
            .into_iter()
            .collect::<Option<Vec<Operand>>>()
            .ok_or_else(|| {
                Ice::new(format!(
                    "a record of `{}` without all its fields at {span:?}",
                    desc.name
                ))
            })?;
        let frame = Frame::Ctor {
            desc,
            fields,
            hole: index,
            hole_ty: self.ty(hole)?,
        };
        Ok(Some((frame, hole)))
    }

    /// The frame of a tuple around its last element, with the others
    /// evaluated in order; `None` when one diverged.
    fn tuple_frame(
        &mut self,
        elems: &[ExprId],
        span: Span,
    ) -> Result<Option<(Frame<'a>, ExprId)>, Ice> {
        let Some((&hole, before)) = elems.split_last() else {
            return Err(Ice::new("an empty tuple around a hole"));
        };
        if elems.len() > TUPLE_INIT_THRESHOLD {
            let arity = count(elems.len())?;
            let Some(obj) = self.tuple_fill(before, arity, span)? else {
                return Ok(None);
            };
            let obj = self.base_local(obj)?;
            return Ok(Some((Frame::Filled { obj, arity }, hole)));
        }
        let mut fields = Vec::with_capacity(elems.len());
        for &elem in before {
            let Some(op) = self.expr_as(elem, Repr::Value)? else {
                return Ok(None);
            };
            fields.push(op);
        }
        fields.push(Operand::Const(Const::Nil));
        Ok(Some((Frame::Tuple { fields }, hole)))
    }

    /// The frame of a record update of `base` around the value listed
    /// last, with the base and the other values evaluated in order; `None`
    /// when one diverged.
    fn update_frame(
        &mut self,
        base: ExprId,
        fields: &'a [UpdateField],
        want: Repr,
        span: Span,
    ) -> Result<Option<(Frame<'a>, ExprId)>, Ice> {
        let Some((last, before)) = fields.split_last() else {
            return Err(Ice::new("a record update without fields around a hole"));
        };
        let Some(base_op) = self.expr(base, false)? else {
            return Ok(None);
        };
        let mut values = Vec::with_capacity(fields.len());
        for field in before {
            let Some(op) = self.expr(field.value, false)? else {
                return Ok(None);
            };
            values.push((op, self.ty(field.value)?));
        }
        let base = self.base_local(base_op)?;
        let frame = Frame::Update {
            base,
            fields,
            values,
            hole_ty: self.ty(last.value)?,
            want,
            span,
        };
        Ok(Some((frame, last.value)))
    }

    fn mc_frames(&mut self) -> Result<&mut Vec<Open<'a>>, Ice> {
        self.mc
            .as_mut()
            .map(|m| &mut m.frames)
            .ok_or_else(|| Ice::new("a hole outside a function with calls modulo cons"))
    }

    /// The container of `frame` with `value` in its hole, as lowering it
    /// would have built it.
    fn build_with(&mut self, frame: &Frame<'a>, value: Operand) -> Result<Operand, Ice> {
        match frame {
            Frame::Ctor {
                desc,
                fields,
                hole,
                hole_ty,
            } => {
                let mut fields = fields.clone();
                let repr = field_of(desc, *hole)?.repr;
                let value = self.to_repr(value, self.repr_of(*hole_ty), repr, *hole_ty)?;
                *slot_op(&mut fields, *hole)? = value;
                self.alloc_ctor(desc, fields)
            }
            Frame::Tuple { fields } => {
                let mut fields = fields.clone();
                if let Some(last) = fields.last_mut() {
                    *last = value;
                }
                let arity = count(fields.len())?;
                let local = self.define(
                    Repr::Value,
                    Rvalue::Alloc {
                        layout: LayoutRef::Tuple(arity),
                        fields,
                    },
                )?;
                Ok(Operand::Local(local))
            }
            Frame::Filled { obj, arity } => {
                self.emit(Stmt::Eval(Rvalue::InitField {
                    obj: *obj,
                    layout: LayoutRef::Tuple(*arity),
                    field: arity.saturating_sub(1),
                    value,
                }))?;
                Ok(Operand::Local(*obj))
            }
            Frame::Update {
                base,
                fields,
                values,
                hole_ty,
                want,
                span,
            } => {
                let mut values = values.clone();
                values.push((value, *hole_ty));
                self.update_with(*base, fields, &values, *want, *span)
            }
            Frame::List { acc, held } => match acc {
                None => self.prepend_all(value, &mut held.clone()),
                Some(list) => self.list_op(RuntimeFn::ListAppend, list.clone(), value),
            },
        }
    }

    /// The container of `frame` with the static `Nil` in its hole, and the
    /// hole's address.
    fn build_hole(&mut self, frame: &Frame<'a>) -> Result<(Operand, Local), Ice> {
        let nil = Operand::Const(Const::Nil);
        match frame {
            Frame::Ctor { desc, hole, .. } => {
                let obj = self.build_with(frame, nil)?;
                let obj = self.base_local(obj)?;
                let at = self.define(
                    Repr::U64,
                    Rvalue::HoleAddr {
                        base: obj,
                        layout: desc.layout,
                        field: *hole,
                    },
                )?;
                Ok((Operand::Local(obj), at))
            }
            Frame::Tuple { fields } => {
                let arity = count(fields.len())?;
                let obj = self.build_with(frame, nil)?;
                let obj = self.base_local(obj)?;
                let at = self.define(
                    Repr::U64,
                    Rvalue::HoleAddr {
                        base: obj,
                        layout: LayoutRef::Tuple(arity),
                        field: arity.saturating_sub(1),
                    },
                )?;
                Ok((Operand::Local(obj), at))
            }
            Frame::Filled { obj, arity } => {
                let at = self.define(
                    Repr::U64,
                    Rvalue::HoleAddr {
                        base: *obj,
                        layout: LayoutRef::Tuple(*arity),
                        field: arity.saturating_sub(1),
                    },
                )?;
                Ok((Operand::Local(*obj), at))
            }
            Frame::Update { fields, span, .. } => {
                let last = fields
                    .last()
                    .ok_or_else(|| Ice::new("a record update without fields around a hole"))?;
                let obj = self.build_with(frame, nil)?;
                let obj = self.base_local(obj)?;
                let at = self.update_hole(obj, last, *span)?;
                Ok((Operand::Local(obj), at))
            }
            Frame::List { .. } => Err(Ice::new("a list's hole has no address")),
        }
    }
}

/// `n` as a field index or arity.
fn count(n: usize) -> Result<u32, Ice> {
    u32::try_from(n).map_err(|_| Ice::new("a container too large"))
}

/// The slot of field `index`.
fn slot(slots: &mut [Option<Operand>], index: u32) -> Result<&mut Option<Operand>, Ice> {
    usize::try_from(index)
        .ok()
        .and_then(|i| slots.get_mut(i))
        .ok_or_else(|| Ice::new(format!("field {index} outside its constructor")))
}

/// The operand of field `index`.
fn slot_op(fields: &mut [Operand], index: u32) -> Result<&mut Operand, Ice> {
    usize::try_from(index)
        .ok()
        .and_then(|i| fields.get_mut(i))
        .ok_or_else(|| Ice::new(format!("field {index} outside its constructor")))
}
