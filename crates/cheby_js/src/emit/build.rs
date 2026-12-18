//! Builds the statements of a function from its graph of blocks.
//!
//! The structure follows the tree of dominators, as in Ramsey's "Beyond
//! Relooper": a node that several jumps reach comes after a labelled block
//! that holds the code before it, and the first node of a loop holds
//! everything that it dominates.
//!
//! A value that is read once is written where it is read. One without an
//! effect can move anywhere but into a loop. Values with an effect wait on a
//! stack, and a reader takes them only when that keeps their order.

use cheby_iface::{Ice, TyKind};
use cheby_mir::{EntryKind, FnKey, Function, LayoutRef, Local, Operand, Repr, Stmt, StrId};

use crate::ast::{At, BinOp, Expr, Func, Label, StmtKind, Var};
use crate::emit::cfg::{Cfg, End, Step};
use crate::emit::cursor;
use crate::emit::tidy;
use crate::emit::unwind::Owned;
use crate::emit::{Block, ItemCx, Unit, arith, holds, rvalue};
use crate::record::{Atom, SymbolId};

/// The largest expression that is written where it is read.
const DEEPEST: usize = 48;
/// The largest `if` that becomes an expression.
const WIDEST: usize = 14;

/// A field of an object that is still to be filled.
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Slot {
    /// `.f{n}`
    Field(u32),
    /// `[n]`
    Index(u32),
    /// The field or the index that a variable holds.
    Key(Var),
}

impl Slot {
    /// The field of `base`.
    pub(super) fn of(&self, base: Expr) -> Expr {
        match self {
            Self::Field(n) => base.member(&format!("f{n}")),
            Self::Index(n) => Expr::Index(Box::new(base), Box::new(Expr::int(i64::from(*n)))),
            Self::Key(v) => Expr::Index(Box::new(base), Box::new(Expr::Var(*v))),
        }
    }

    /// The value that a [`Slot::Key`] holds for it.
    fn key(&self) -> Expr {
        match self {
            Self::Field(n) => Expr::Str(format!("f{n}").into()),
            Self::Index(n) => Expr::int(i64::from(*n)),
            Self::Key(v) => Expr::Var(*v),
        }
    }
}

/// What stands for a local.
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Val {
    /// It is not defined yet, or its one reader has it.
    Gone,
    /// A name or a literal.
    Atom(Expr),
    /// A value without an effect, for its one reader.
    Deferred(Expr),
    /// A value with an effect, on the stack.
    Pending,
    Hole(Expr, Slot),
}

/// A value that a function value captured.
#[derive(Clone, Debug)]
pub(super) struct Capture {
    pub(super) expr: Expr,
    pub(super) known: Vec<Atom>,
    /// Whether it may hold a handle.
    pub(super) holds: bool,
}

/// A function value.
#[derive(Debug)]
pub(super) struct FnValue {
    pub(super) expr: Expr,
    pub(super) atom: Atom,
    /// Whether the code reads the function value that runs, by the name
    /// that was given for it.
    pub(super) names_itself: bool,
}

#[derive(Debug)]
pub(super) struct Builder<'c, 'a> {
    pub(super) cx: &'c mut Unit<'a>,
    pub(super) item: &'c mut ItemCx,
    pub(super) cfg: Cfg<'a>,
    pub(super) vals: Vec<Val>,
    /// What is known of the functions in a local.
    pub(super) known: Vec<Option<Vec<Atom>>>,
    /// The locals whose counts are written.
    pub(super) counts: Vec<bool>,
    /// The values that wait to be read, in the order of their effects.
    stack: Vec<(usize, Expr)>,
    pub(super) out: Block,
    /// The node that is built, and the last one that is not a copy.
    node: usize,
    real: usize,
    pub(super) at: At,
    /// The labels of the block before a node and of the loop it starts.
    joins: Vec<Option<Label>>,
    loops: Vec<Option<Label>>,
    labels: u32,
    /// The variables that a loop assigns again.
    changing: Vec<Var>,
    /// The variables that stay what they are until what they hold is
    /// released: the parameters and those of an unwinding.
    steady: Vec<Var>,
    /// The variable that names the field of a hole.
    keys: Vec<Option<Var>>,
    /// Whether the holes are fields of several names.
    many_holes: bool,
    /// The running function value, with what it captured.
    pub(super) this: Option<usize>,
    pub(super) env: Vec<Capture>,
    pub(super) names_itself: bool,
    pub(super) owned: Owned,
    /// The list that was taken apart last, and the place of its head.
    pub(super) head: Option<(Expr, Expr)>,
}

/// The parameters and the statements of the item that `f` becomes.
pub(super) fn item_function<'a>(
    cx: &mut Unit<'a>,
    item: &mut ItemCx,
    f: &'a Function,
) -> Result<(Vec<Var>, Block), Ice> {
    let mut b = Builder::new(cx, item, f, None)?;
    let mut params = Vec::with_capacity(f.params.len());
    for (n, &p) in f.params.iter().enumerate() {
        let l = b.cfg.local(0, p);
        params.push(b.param(l)?);
        let n = u32::try_from(n).map_err(|_| Ice::new("too many parameters"))?;
        if b.may_be_function(l) {
            // A step of a loop gives a parameter that it changes another
            // value, which it lets escape.
            let known = if b.cfg.changes(l) {
                vec![Atom::Param(n), Atom::Data]
            } else {
                vec![Atom::Param(n)]
            };
            b.know(l, known);
        }
    }
    Ok((params, b.run()?.0))
}

/// The function value with the code `key` that captured `env`. The name
/// `this` stands for the value in its own code.
pub(super) fn function_value(
    cx: &mut Unit<'_>,
    item: &mut ItemCx,
    key: FnKey,
    env: Vec<Capture>,
    this: Expr,
) -> Result<FnValue, Ice> {
    if let FnKey::ValueShim(def) = key
        && env.is_empty()
    {
        let symbol = cx.item_of(def)?;
        return Ok(FnValue {
            expr: Expr::FnValue(symbol),
            atom: Atom::Item(symbol),
            names_itself: false,
        });
    }
    let f = cx.function_of(key)?;
    let id = item.func();
    let held: Vec<bool> = env.iter().map(|c| c.holds).collect();
    let mut b = Builder::new(cx, item, f, Some(&held))?;
    let mut locals = f.params.iter().map(|&p| b.cfg.local(0, p));
    let own = locals
        .next()
        .ok_or_else(|| Ice::new("a closure without its own value"))?;
    let locals: Vec<usize> = locals.collect();
    b.this = Some(own);
    for c in &env {
        if let Expr::Var(v) = &c.expr {
            b.steady.push(*v);
        }
    }
    b.env = env;
    b.set(own, Val::Atom(this))?;
    b.know(own, vec![Atom::Func(id)]);
    let mut params = Vec::with_capacity(locals.len());
    for l in locals {
        params.push(b.param(l)?);
    }
    let (body, names_itself) = b.run()?;
    Ok(FnValue {
        expr: Expr::Func(Box::new(Func { id, params, body })),
        atom: Atom::Func(id),
        names_itself,
    })
}

impl<'c, 'a> Builder<'c, 'a> {
    /// The builder of `f`. For the code of a function value, `held` says which
    /// of its captures may hold a handle.
    fn new(
        cx: &'c mut Unit<'a>,
        item: &'c mut ItemCx,
        f: &'a Function,
        held: Option<&[bool]>,
    ) -> Result<Self, Ice> {
        let mut cfg = Cfg::new(cx, f)?;
        let counts = if item.counted {
            holds::locals(cx, &cfg, held)
        } else {
            vec![false; cfg.locals.len()]
        };
        cfg.analyze(&counts)?;
        if !cfg.reducible {
            return Err(Ice::new(
                "the graph of a function has a loop with two entries",
            ));
        }
        let mut slots: Vec<Slot> = Vec::new();
        for (layout, field) in cfg.holes() {
            let (_, slot) = slot_of(Expr::Undefined, layout, field);
            if !slots.contains(&slot) {
                slots.push(slot);
            }
        }
        let locals = cfg.locals.len();
        let nodes = cfg.nodes.len();
        let entry = cfg.entry;
        Ok(Self {
            cx,
            item,
            cfg,
            vals: vec![Val::Gone; locals],
            known: vec![None; locals],
            counts,
            stack: Vec::new(),
            out: Vec::new(),
            node: entry,
            real: entry,
            at: None,
            joins: vec![None; nodes],
            loops: vec![None; nodes],
            labels: 0,
            changing: Vec::new(),
            steady: Vec::new(),
            keys: vec![None; locals],
            many_holes: slots.len() > 1,
            this: None,
            env: Vec::new(),
            names_itself: false,
            owned: Owned::new(),
            head: None,
        })
    }

    /// The statements of the function, and whether they read the function
    /// value that runs.
    fn run(mut self) -> Result<(Block, bool), Ice> {
        self.tick()?;
        self.tree(self.cfg.entry)?;
        self.flush()?;
        let body = std::mem::take(&mut self.out);
        let mut body = tidy::function(body);
        let list = |name: &str| crate::record::Symbol::Runtime {
            file: "list.mjs".into(),
            name: name.into(),
        };
        if let (Some(at), Some(slice)) = (
            self.cx.symbols.known(&list("$listAt")),
            self.cx.symbols.known(&list("$listSlice")),
        ) {
            cursor::lists(&mut body, cursor::Lists { at, slice }, self.item)?;
        }
        let body = self.guarded(body)?;
        Ok((body, self.names_itself))
    }

    // Locals

    /// The name of the local `l` in the source.
    pub(super) fn name_of(&self, l: usize) -> Option<Box<str>> {
        let name = self.cfg.locals.get(l)?.name?;
        // The compiler's own names start with a sign.
        let text = self
            .cx
            .defs
            .globals
            .names
            .get(name)
            .trim_start_matches(|c: char| !c.is_alphanumeric() && c != '_');
        (!text.is_empty()).then(|| text.into())
    }

    /// A variable for the parameter `l`.
    fn param(&mut self, l: usize) -> Result<Var, Ice> {
        let var = self.item.var(self.name_of(l))?;
        self.set(l, Val::Atom(Expr::Var(var)))?;
        self.steady.push(var);
        if self.cfg.changes(l) {
            self.changing.push(var);
        }
        Ok(var)
    }

    pub(super) fn set(&mut self, l: usize, val: Val) -> Result<(), Ice> {
        *self
            .vals
            .get_mut(l)
            .ok_or_else(|| Ice::new("a local without a place"))? = val;
        Ok(())
    }

    /// Whether the value of `l` may be a function or a dictionary, or a value
    /// of a type that generic code does not know.
    pub(super) fn may_be_function(&self, l: usize) -> bool {
        self.cfg.locals.get(l).is_some_and(|decl| {
            decl.repr == Repr::Value
                && decl.ty.is_none_or(|ty| {
                    matches!(
                        self.cx.defs.globals.types.kind(ty),
                        TyKind::Fn { .. } | TyKind::Param(_)
                    )
                })
        })
    }

    pub(super) fn know(&mut self, l: usize, atoms: Vec<Atom>) {
        if let Some(k) = self.known.get_mut(l) {
            *k = Some(atoms);
        }
    }

    /// What is known of the functions in `op`.
    pub(super) fn known_of(&mut self, source: usize, op: &Operand) -> Result<Vec<Atom>, Ice> {
        match op {
            Operand::Const(c) => self.cx.const_atoms(c),
            Operand::Local(l) => {
                let l = self.cfg.local(source, *l);
                Ok(self.known_local(l))
            }
        }
    }

    fn known_local(&self, l: usize) -> Vec<Atom> {
        match self.known.get(l) {
            Some(Some(atoms)) => atoms.clone(),
            _ if self.may_be_function(l) => vec![Atom::Data],
            _ => Vec::new(),
        }
    }

    /// What is known of `op` is known of `l`.
    pub(super) fn copy_known(&mut self, source: usize, op: &Operand, l: usize) -> Result<(), Ice> {
        let known = self.known_of(source, op)?;
        self.know(l, known);
        Ok(())
    }

    /// Notes that the functions in `ops` go into data.
    pub(super) fn escapes(&mut self, source: usize, ops: &[Operand]) -> Result<(), Ice> {
        for op in ops {
            let known = self.known_of(source, op)?;
            self.item.escape(&known);
        }
        Ok(())
    }

    // Values

    /// The string `id` of the function `source`.
    pub(super) fn string(&self, source: usize, id: StrId) -> Result<Expr, Ice> {
        self.cfg
            .source(source)?
            .strings
            .get(id)
            .map(|s| Expr::Str(s.clone()))
            .ok_or_else(|| Ice::new("a string constant without its text"))
    }

    pub(super) fn operand(&mut self, source: usize, op: &Operand) -> Result<Expr, Ice> {
        self.operands(source, &[op])?
            .pop()
            .ok_or_else(|| Ice::new("an operand was lost"))
    }

    /// The operands of one reader, which evaluates them in this order.
    pub(super) fn operands(&mut self, source: usize, ops: &[&Operand]) -> Result<Vec<Expr>, Ice> {
        let pending: Vec<usize> = ops
            .iter()
            .filter_map(|op| op.local())
            .map(|l| self.cfg.local(source, l))
            .filter(|&l| self.vals.get(l) == Some(&Val::Pending))
            .collect();
        if !pending.is_empty() {
            // The top of the stack that the reader takes in the same order.
            let mut kept = self.stack.len();
            let mut rest = pending.as_slice();
            while let Some((below, &(l, _))) = self
                .stack
                .get(..kept)
                .and_then(<[(usize, Expr)]>::split_last)
                .map(|(top, below)| (below.len(), top))
            {
                let Some(at) = rest.iter().rposition(|&p| p == l) else {
                    break;
                };
                rest = rest.get(..at).unwrap_or_default();
                kept = below;
            }
            // What the reader takes from below that gets a name before it.
            let first = self
                .stack
                .get(..kept)
                .and_then(|s| s.iter().rposition(|(l, _)| pending.contains(l)));
            if let Some(first) = first {
                let mut above = self.stack.split_off(first.saturating_add(1));
                self.flush()?;
                self.stack.append(&mut above);
            }
        }
        let mut out = Vec::with_capacity(ops.len());
        for op in ops {
            out.push(match op {
                Operand::Const(c) => {
                    let strings = &self.cfg.source(source)?.strings;
                    self.cx.constant(c, strings)?
                }
                Operand::Local(l) => {
                    let l = self.cfg.local(source, *l);
                    self.read(l)?
                }
            });
        }
        Ok(out)
    }

    /// The value of the local `l`.
    fn read(&mut self, l: usize) -> Result<Expr, Ice> {
        if self.this == Some(l) {
            self.names_itself = true;
        }
        let slot = self
            .vals
            .get_mut(l)
            .ok_or_else(|| Ice::new("a local without a place"))?;
        match slot {
            Val::Atom(e) => Ok(e.clone()),
            Val::Deferred(_) => {
                let Val::Deferred(e) = std::mem::replace(slot, Val::Gone) else {
                    return Err(Ice::new("a value was lost"));
                };
                Ok(e)
            }
            Val::Pending => {
                *slot = Val::Gone;
                let at = self
                    .stack
                    .iter()
                    .position(|(s, _)| *s == l)
                    .ok_or_else(|| Ice::new("a value is not on the stack"))?;
                Ok(self.stack.remove(at).1)
            }
            Val::Gone => Err(Ice::new(format!("_{l} is read without a value"))),
            Val::Hole(..) => Err(Ice::new("a hole is no value")),
        }
    }

    /// The local `l` gets the value `e`.
    pub(super) fn define(&mut self, l: usize, e: Expr) -> Result<(), Ice> {
        let reads = self.cfg.reads.get(l).copied().unwrap_or_default();
        let effect = e.has_effect();
        if reads.count == 0 {
            self.set(l, Val::Gone)?;
            return if effect {
                self.emit(StmtKind::Expr(e))
            } else {
                Ok(())
            };
        }
        if self.cfg.is_pinned(l)
            && let Expr::Var(v) = e
            && !self.steady.contains(&v)
        {
            // The variable of an unwinding is the function's, so a loop
            // assigns it again.
            return self.name(l, e);
        }
        if e.is_atom() {
            // A parameter that a pattern takes apart has no name of its own.
            if let Expr::Var(v) = e
                && let Some(name) = self.name_of(l)
                && let Some(slot) = usize::try_from(v.0)
                    .ok()
                    .and_then(|n| self.item.vars.get_mut(n))
                && slot.is_none()
            {
                *slot = Some(name);
            }
            return self.set(l, Val::Atom(e));
        }
        if reads.count == 1 && e.size() <= DEEPEST {
            if effect && reads.node == self.node {
                self.stack.push((l, e));
                return self.set(l, Val::Pending);
            }
            if !effect && self.cfg.may_move(self.node, reads.node)? {
                return self.set(l, Val::Deferred(e));
            }
        }
        self.name(l, e)
    }

    /// Declares a variable for `l` with the value `e`.
    pub(super) fn name(&mut self, l: usize, e: Expr) -> Result<(), Ice> {
        let var = self.item.var(self.name_of(l))?;
        self.emit(StmtKind::Let(var, Some(e)))?;
        self.pin(l, var);
        self.set(l, Val::Atom(Expr::Var(var)))
    }

    /// Notes that `var` is the variable of `l`.
    fn pin(&mut self, l: usize, var: Var) {
        if self.cfg.is_pinned(l) {
            self.steady.push(var);
            self.changing.push(var);
        }
    }

    /// `e` as a name or a literal.
    pub(super) fn named(&mut self, e: Expr) -> Result<Expr, Ice> {
        if e.is_atom() {
            return Ok(e);
        }
        let var = self.item.var(None)?;
        self.emit(StmtKind::Let(var, Some(e)))?;
        Ok(Expr::Var(var))
    }

    /// `e` as a name or a literal that a function value can read later.
    pub(super) fn captured(&mut self, e: Expr) -> Result<Expr, Ice> {
        let Expr::Var(v) = e else {
            return self.named(e);
        };
        if !self.changing.contains(&v) {
            return Ok(e);
        }
        let name = self
            .item
            .vars
            .get(usize::try_from(v.0).unwrap_or(usize::MAX))
            .cloned()
            .flatten();
        let copy = self.item.var(name)?;
        self.emit(StmtKind::Let(copy, Some(e)))?;
        Ok(Expr::Var(copy))
    }

    // Statements

    /// Writes a statement after those that wait.
    pub(super) fn emit(&mut self, kind: StmtKind) -> Result<(), Ice> {
        self.flush()?;
        if kind.has_effect() {
            self.announce()?;
        }
        if kind.is_compound() {
            self.owned.written = None;
        }
        self.out.push(kind.at(self.at));
        Ok(())
    }

    /// Gives the values on the stack names, in order.
    pub(super) fn flush(&mut self) -> Result<(), Ice> {
        if !self.stack.is_empty() {
            self.announce()?;
        }
        for (l, e) in std::mem::take(&mut self.stack) {
            let var = self.item.var(self.name_of(l))?;
            self.pin(l, var);
            self.out.push(StmtKind::Let(var, Some(e)).at(self.at));
            self.set(l, Val::Atom(Expr::Var(var)))?;
        }
        Ok(())
    }

    /// The statements that `f` writes.
    fn capture(&mut self, f: impl FnOnce(&mut Self) -> Result<(), Ice>) -> Result<Block, Ice> {
        self.flush()?;
        let outer = std::mem::take(&mut self.out);
        let (node, real, at) = (self.node, self.real, self.at);
        let (now, written) = (self.owned.now, self.owned.written);
        f(self)?;
        self.flush()?;
        (self.node, self.real, self.at) = (node, real, at);
        (self.owned.now, self.owned.written) = (now, written);
        Ok(std::mem::replace(&mut self.out, outer))
    }

    const fn label(&mut self) -> Label {
        let n = self.labels;
        self.labels = n.saturating_add(1);
        Label(n)
    }

    // Structure

    /// The node `n` and everything that it dominates. Its parameters have
    /// their values.
    fn tree(&mut self, n: usize) -> Result<(), Ice> {
        if !self.cfg.place(n)?.is_loop {
            return self.body(n);
        }
        let label = self.label();
        if let Some(slot) = self.loops.get_mut(n) {
            *slot = Some(label);
        }
        let body = self.capture(|b| {
            b.owned.written = None;
            b.tick()?;
            b.body(n)
        })?;
        self.emit(StmtKind::Loop(label, body))
    }

    /// In code that evaluates constants (D-2448), a call of `$tick`, which
    /// ends an evaluation that runs past its time limit (D-2458). Every
    /// function entry and every turn of a loop has one, as on native, whose
    /// watchdog interrupts at function entries and tail calls.
    fn tick(&mut self) -> Result<(), Ice> {
        if self.cx.lazy.is_none() {
            return Ok(());
        }
        let tick = self.cx.runtime("consteval.mjs", "$tick")?;
        self.emit(StmtKind::Expr(Expr::Call(
            Box::new(Expr::Sym(tick)),
            Vec::new(),
        )))
    }

    fn body(&mut self, n: usize) -> Result<(), Ice> {
        self.node = n;
        let mut joins = Vec::new();
        if !self.cfg.place(n)?.copied {
            self.real = n;
            joins.clone_from(&self.cfg.place(n)?.joins);
        }
        let node = self.cfg.node_at(n)?;
        let (source, end_at) = (node.source, node.end_at);
        for step in node.steps.clone() {
            self.at = step.at;
            if rvalue::may_throw(step.stmt) {
                self.owns(source, step.pad)?;
            }
            self.step(source, step)?;
        }
        self.at = end_at;
        self.before(n, &joins)
    }

    fn step(&mut self, source: usize, step: Step<'a>) -> Result<(), Ice> {
        match step.stmt {
            Stmt::Assign { dst, value } => self.assign(source, *dst, value),
            Stmt::Eval(value) => self.eval(source, value),
            Stmt::Dup(l) => self.count(source, *l, "$dup"),
            Stmt::Drop(l) => self.count(source, *l, "$drop"),
            Stmt::ClearUnwind => Ok(()),
            Stmt::DropKeep { .. } => Err(Ice::new("fused counts reached the JS emitter")),
        }
    }

    /// A count of the local `l`.
    fn count(&mut self, source: usize, l: Local, name: &str) -> Result<(), Ice> {
        let e = self.operand(source, &Operand::Local(l))?;
        let f = self.cx.rt(name)?;
        self.emit(StmtKind::Expr(Expr::call(f, vec![e])))
    }

    /// The end of `n`, before the nodes `joins` that several of its jumps
    /// reach, and those nodes.
    fn before(&mut self, n: usize, joins: &[usize]) -> Result<(), Ice> {
        let Some((&last, rest)) = joins.split_last() else {
            return self.end(n);
        };
        let label = self.label();
        if let Some(slot) = self.joins.get_mut(last) {
            *slot = Some(label);
        }
        self.flush()?;
        let params = self.live_params(last)?;
        let mut vars = Vec::with_capacity(params.len());
        for &(_, p) in &params {
            let var = self.item.var(self.name_of(p))?;
            vars.push(var);
            if self.cfg.is_hole(p) {
                let key = self.many_holes.then(|| self.item.var(None)).transpose()?;
                vars.extend(key);
                let slot = self.hole_slot(key)?;
                self.set(p, Val::Hole(Expr::Var(var), slot))?;
            } else {
                self.set(p, Val::Atom(Expr::Var(var)))?;
            }
            self.pin(p, var);
            if self.cfg.changes(p) {
                self.changing.push(var);
                self.know(p, vec![Atom::Data]);
            } else {
                self.know(p, Vec::new());
            }
        }
        let body = self.capture(|b| b.before(n, rest))?;
        if let ([(_, p)], [var]) = (params.as_slice(), vars.as_slice())
            && !self.cfg.place(last)?.is_loop
            && let Some(e) = as_value(&body, *var, label)
            && e.size() <= WIDEST
            && !e.has_func()
        {
            self.node = last;
            self.real = last;
            self.define(*p, e)?;
        } else {
            for var in vars {
                self.emit(StmtKind::Let(var, None))?;
            }
            self.emit(StmtKind::Block(label, body))?;
        }
        self.tree(last)
    }

    /// The field that every hole is, or the one that `key` names.
    fn hole_slot(&self, key: Option<Var>) -> Result<Slot, Ice> {
        if let Some(key) = key {
            return Ok(Slot::Key(key));
        }
        let (layout, field) = self
            .cfg
            .holes()
            .first()
            .copied()
            .ok_or_else(|| Ice::new("a hole of no object"))?;
        Ok(slot_of(Expr::Undefined, layout, field).1)
    }

    /// The parameters of `n` that something reads, with their positions.
    fn live_params(&self, n: usize) -> Result<Vec<(usize, usize)>, Ice> {
        Ok(self
            .cfg
            .node_at(n)?
            .params
            .iter()
            .copied()
            .enumerate()
            .filter(|&(_, p)| {
                !self.cfg.is_alias(p) && self.cfg.reads.get(p).is_some_and(|r| r.count > 0)
            })
            .collect())
    }

    /// The jump, the branch or the return at the end of `n`.
    fn end(&mut self, n: usize) -> Result<(), Ice> {
        let node = self.cfg.node_at(n)?;
        let source = node.source;
        let pad = node.end_pad;
        match node.end.clone() {
            End::Return(op) => {
                self.escapes(source, std::slice::from_ref(op))?;
                let mut e = self.operand(source, op)?;
                // A test gives nil, or the text of its `Err`, as it is.
                if let FnKey::Entry(kind) = self.cfg.source(source)?.key
                    && !matches!(kind, EntryKind::Test(_))
                {
                    e = status(e);
                }
                self.emit(StmtKind::Return(e))
            }
            End::Tail(callee, args) => {
                self.owns(source, pad)?;
                let e = self.call(source, callee, args, true)?;
                self.emit(StmtKind::Return(e))
            }
            End::Goto(t, args) => self.jump(source, t, args),
            End::Branch(c, a, b) => {
                let c = self.operand(source, c)?;
                self.before_arms(&c)?;
                let a = self.capture(|s| s.jump(source, a, &[]))?;
                let b = self.capture(|s| s.jump(source, b, &[]))?;
                self.emit(StmtKind::If(c, a, b))
            }
            End::Switch(on, cases, default) => {
                let repr = self.cfg.source(source)?.operand_repr(on)?;
                let e = self.operand(source, on)?;
                self.before_arms(&e)?;
                self.switch(source, repr, e, cases, default)
            }
            End::Panic(kind, message, loc) => {
                self.owns(source, pad)?;
                let message = match message {
                    Some(op) => self.operand(source, op)?,
                    None => Expr::Undefined,
                };
                let loc = self.string(source, loc)?;
                let f = self.cx.rt("$panic")?;
                let code = Expr::int(i64::from(kind.code()));
                self.emit(StmtKind::Panic(Expr::call(f, vec![code, message, loc])))
            }
            End::Unreachable => self.flush(),
        }
    }

    /// Writes what must come before the arms of an `if` or a `switch` on `on`.
    fn before_arms(&mut self, on: &Expr) -> Result<(), Ice> {
        self.flush()?;
        if on.has_effect() {
            self.announce()?;
        }
        Ok(())
    }

    fn switch(
        &mut self,
        source: usize,
        repr: Repr,
        on: Expr,
        mut cases: Vec<(Vec<u64>, usize)>,
        default: Option<usize>,
    ) -> Result<(), Ice> {
        let last = match default {
            Some(t) => t,
            None => {
                cases
                    .pop()
                    .ok_or_else(|| Ice::new("a switch without cases"))?
                    .1
            }
        };
        if let [(values, t)] = cases.as_slice()
            && let [value] = values.as_slice()
        {
            let value = arith::case(repr, *value)?;
            let c = if value == Expr::Bool(true) {
                on
            } else if value == Expr::Bool(false) {
                on.negated()
            } else {
                Expr::bin(BinOp::Same, on, value)
            };
            let a = self.capture(|s| s.jump(source, *t, &[]))?;
            let b = self.capture(|s| s.jump(source, last, &[]))?;
            return self.emit(StmtKind::If(c, a, b));
        }
        let mut arms = Vec::with_capacity(cases.len().saturating_add(1));
        for (values, t) in cases {
            let values = values
                .into_iter()
                .map(|v| arith::case(repr, v))
                .collect::<Result<Vec<_>, _>>()?;
            arms.push((values, self.capture(|s| s.jump(source, t, &[]))?));
        }
        let other = self.capture(|s| s.jump(source, last, &[]))?;
        arms.push((Vec::new(), other));
        self.emit(StmtKind::Switch(on, arms))
    }

    /// The jump to `to` with `args`.
    fn jump(&mut self, source: usize, to: usize, args: &[Operand]) -> Result<(), Ice> {
        let mut params = Vec::new();
        let mut ops = Vec::new();
        for (n, p) in self.live_params(to)? {
            let op = args
                .get(n)
                .ok_or_else(|| Ice::new("a jump without an argument"))?;
            if op.local().map(|l| self.cfg.local(source, l)) == Some(p) {
                continue;
            }
            params.push(p);
            ops.push(op);
        }
        let place = self.cfg.place(to)?;
        let (copied, is_loop) = (place.copied, place.is_loop);
        let back = !copied && self.cfg.goes_back(self.real, to)?;
        let join = !copied && !back && self.cfg.is_join(to)?;
        let mut known = Vec::with_capacity(ops.len());
        for op in &ops {
            known.push(self.known_of(source, op)?);
        }
        if back || join {
            for (&p, known) in params.iter().zip(known) {
                if self.cfg.changes(p) {
                    self.item.escape(&known);
                } else if let Some(Some(all)) = self.known.get_mut(p) {
                    all.extend(known);
                    all.sort();
                    all.dedup();
                }
            }
            let moves = self.moves(source, &params, &ops)?;
            self.move_all(moves)?;
            let label = |labels: &[Option<Label>]| {
                labels
                    .get(to)
                    .copied()
                    .flatten()
                    .ok_or_else(|| Ice::new("a jump to a place without a label"))
            };
            let kind = if back {
                StmtKind::Continue(label(&self.loops)?)
            } else {
                StmtKind::Break(label(&self.joins)?)
            };
            return self.emit(kind);
        }
        let values = self.arguments(source, &params, &ops)?;
        if !copied && is_loop {
            for ((&p, value), known) in params.iter().zip(values).zip(known) {
                self.start(p, value, known)?;
            }
            return self.tree(to);
        }
        self.node = to;
        for ((&p, value), known) in params.iter().zip(values).zip(known) {
            self.know(p, known);
            match value {
                (e, None) => self.define(p, e)?,
                (e, Some(slot)) => self.set(p, Val::Hole(e, slot))?,
            }
        }
        self.body(to)
    }

    /// The values of the arguments `ops` for `params`, a hole as its object
    /// and its field.
    fn arguments(
        &mut self,
        source: usize,
        params: &[usize],
        ops: &[&Operand],
    ) -> Result<Vec<(Expr, Option<Slot>)>, Ice> {
        let mut holes = Vec::new();
        let mut plain = Vec::new();
        for (&p, &op) in params.iter().zip(ops) {
            if self.cfg.is_hole(p) {
                let l = op.local().ok_or_else(|| Ice::new("a hole is a local"))?;
                let l = self.cfg.local(source, l);
                let Some(Val::Hole(base, slot)) = self.vals.get(l) else {
                    return Err(Ice::new("a hole has no object"));
                };
                holes.push(Some((base.clone(), Some(slot.clone()))));
            } else {
                holes.push(None);
                plain.push(op);
            }
        }
        let mut plain = self.operands(source, &plain)?.into_iter();
        holes
            .into_iter()
            .map(|hole| match hole {
                Some(hole) => Ok(hole),
                None => plain
                    .next()
                    .map(|e| (e, None))
                    .ok_or_else(|| Ice::new("an argument was lost")),
            })
            .collect()
    }

    /// Declares the variable of the loop's parameter `p`.
    fn start(
        &mut self,
        p: usize,
        (e, slot): (Expr, Option<Slot>),
        known: Vec<Atom>,
    ) -> Result<(), Ice> {
        let var = self.item.var(self.name_of(p))?;
        self.emit(StmtKind::Let(var, Some(e)))?;
        if let Some(slot) = slot {
            let key = self.many_holes.then(|| self.item.var(None)).transpose()?;
            if let Some(key) = key {
                self.emit(StmtKind::Let(key, Some(slot.key())))?;
                if let Some(k) = self.keys.get_mut(p) {
                    *k = Some(key);
                }
            }
            let slot = self.hole_slot(key)?;
            return self.set(p, Val::Hole(Expr::Var(var), slot));
        }
        self.pin(p, var);
        if self.cfg.changes(p) {
            self.changing.push(var);
            self.item.escape(&known);
            self.know(p, vec![Atom::Data]);
        } else {
            self.know(p, known);
        }
        self.set(p, Val::Atom(Expr::Var(var)))
    }

    /// The assignments of `ops` to the variables of `params`.
    fn moves(
        &mut self,
        source: usize,
        params: &[usize],
        ops: &[&Operand],
    ) -> Result<Vec<(Var, Expr)>, Ice> {
        let mut moves = Vec::with_capacity(params.len());
        let values = self.arguments(source, params, ops)?;
        for (&p, (e, from)) in params.iter().zip(values) {
            match self.vals.get(p) {
                Some(Val::Atom(Expr::Var(v))) => moves.push((*v, e)),
                Some(Val::Hole(Expr::Var(v), slot)) => {
                    moves.push((*v, e));
                    if let (Slot::Key(key), Some(from)) = (slot, from) {
                        moves.push((*key, from.key()));
                    }
                }
                _ => return Err(Ice::new("a parameter without a variable")),
            }
        }
        moves.retain(|(v, e)| *e != Expr::Var(*v));
        Ok(moves)
    }

    /// Assigns all `moves` at once.
    fn move_all(&mut self, mut moves: Vec<(Var, Expr)>) -> Result<(), Ice> {
        if moves.iter().filter(|(_, e)| e.has_effect()).count() > 1 {
            for (_, e) in &mut moves {
                if e.has_effect() {
                    let value = std::mem::replace(e, Expr::Undefined);
                    *e = self.named(value)?;
                }
            }
        }
        while !moves.is_empty() {
            // A variable that no other value reads can change now.
            // What has an effect comes first: an unwinding from it reads the
            // old values.
            let is_free = |n: usize, v: Var| {
                !moves
                    .iter()
                    .enumerate()
                    .any(|(m, (_, e))| m != n && e.reads(v))
            };
            let free = match moves.iter().position(|(_, e)| e.has_effect()) {
                Some(n) => moves
                    .get(n)
                    .is_some_and(|&(v, _)| is_free(n, v))
                    .then_some(n),
                None => moves
                    .iter()
                    .enumerate()
                    .position(|(n, &(v, _))| is_free(n, v)),
            };
            if let Some(free) = free {
                let (v, e) = moves.remove(free);
                self.emit(StmtKind::Assign(v, e))?;
            } else if let Some(e) = saved(&mut moves) {
                let value = std::mem::replace(e, Expr::Undefined);
                let var = self.item.var(None)?;
                *e = Expr::Var(var);
                self.emit(StmtKind::Let(var, Some(value)))?;
            } else {
                return Err(Ice::new("moves that wait for nothing"));
            }
        }
        Ok(())
    }

    /// An export of a JS file.
    pub(super) fn foreign(&mut self, callee: &cheby_mir::JsCallee) -> Result<SymbolId, Ice> {
        self.cx.symbols.id(crate::record::Symbol::Foreign {
            module: callee.module.clone(),
            file: callee.file.clone(),
            name: callee.name.clone(),
        })
    }
}

/// The value that gets a name of its own when no move can come first: the one
/// with an effect, or one that reads the variable of another move. Any other
/// one keeps no variable from changing, so to name it would not help.
fn saved(moves: &mut [(Var, Expr)]) -> Option<&mut Expr> {
    let keeps = |n: usize, e: &Expr| {
        moves
            .iter()
            .enumerate()
            .any(|(m, &(v, _))| m != n && e.reads(v))
    };
    let n = moves
        .iter()
        .position(|(_, e)| e.has_effect())
        .or_else(|| (0..).zip(&*moves).position(|(n, (_, e))| keeps(n, e)))?;
    moves.get_mut(n).map(|(_, e)| e)
}

/// The status that an entry returns, which is a plain number on JS.
fn status(e: Expr) -> Expr {
    if let Expr::Num(n) = &e {
        return Expr::Num(n.trim_end_matches('n').into());
    }
    arith::global("Number", "", vec![e])
}

/// The place of field `n` of `base`, a constructor or a tuple.
pub(super) fn slot_of(base: Expr, layout: LayoutRef, n: u32) -> (Expr, Slot) {
    if let LayoutRef::Tuple(arity) = layout
        && arity > 8
    {
        (base.member("a"), Slot::Index(n))
    } else {
        (base, Slot::Field(n))
    }
}

/// The value that `body` gives `var`, if that is all it does before it
/// leaves `label`.
fn as_value(body: &Block, var: Var, label: Label) -> Option<Expr> {
    let body = match body.split_last() {
        Some((last, rest)) if last.kind == StmtKind::Break(label) => rest,
        _ => body.as_slice(),
    };
    let [only] = body else {
        return None;
    };
    match &only.kind {
        StmtKind::Assign(v, e) if *v == var => Some(e.clone()),
        StmtKind::If(c, a, b) => {
            let (a, b) = (as_value(a, var, label)?, as_value(b, var, label)?);
            Some(choice(c.clone(), a, b))
        }
        StmtKind::Assign(..)
        | StmtKind::Let(..)
        | StmtKind::Store(..)
        | StmtKind::Expr(_)
        | StmtKind::Panic(_)
        | StmtKind::Switch(..)
        | StmtKind::Block(..)
        | StmtKind::Loop(..)
        | StmtKind::Break(_)
        | StmtKind::Continue(_)
        | StmtKind::Return(_)
        | StmtKind::Try(..)
        | StmtKind::Throw(_) => None,
    }
}

/// `c ? a : b`, in its shortest form. A `Bool` on one side says that the
/// other is one too.
fn choice(c: Expr, a: Expr, b: Expr) -> Expr {
    match (a, b) {
        (Expr::Bool(true), Expr::Bool(false)) => c,
        (Expr::Bool(false), Expr::Bool(true)) => c.negated(),
        (a, Expr::Bool(false)) => Expr::bin(BinOp::And, c, a),
        (Expr::Bool(true), b) => Expr::bin(BinOp::Or, c, b),
        (Expr::Bool(false), b) => Expr::bin(BinOp::And, c.negated(), b),
        (a, Expr::Bool(true)) => Expr::bin(BinOp::Or, c.negated(), a),
        (a, b) => {
            if let Expr::Bin(BinOp::NotSame, x, y) = c {
                Expr::cond(Expr::Bin(BinOp::Same, x, y), b, a)
            } else {
                Expr::cond(c, a, b)
            }
        }
    }
}
