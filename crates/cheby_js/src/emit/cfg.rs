//! The graph of blocks that one JS function is built from.
//!
//! It is a MIR function's, with three changes. A self tail call is a jump to
//! the entry, whose parameters are then the function's. The clone that
//! continues a call modulo cons (D-2251) is a part of the graph, entered by a
//! jump, so the loop needs no function of its own. And a small block that
//! ends the function, or only jumps, is copied to every place that jumps to
//! it.
//!
//! Locals and blocks are numbered over all MIR functions in the graph.

use cheby_iface::{DefId, Ice, Idx};
use cheby_mir::{
    BlockId, Callee, FnKey, Function, Local, LocalDecl, Operand, PanicKind, Rvalue, Stmt, StrId,
    Terminator,
};

use crate::ast::At;
use crate::emit::Unit;
use crate::emit::rvalue;

/// A MIR function in the graph.
#[derive(Debug)]
pub(super) struct Source<'m> {
    pub(super) f: &'m Function,
    /// The numbers of its first local and its first block.
    locals: usize,
    blocks: usize,
}

/// A statement with its position and the pad of a panic in it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Step<'m> {
    pub(super) stmt: &'m Stmt,
    pub(super) at: At,
    pub(super) pad: Option<BlockId>,
}

/// How a node ends.
#[derive(Clone, Debug)]
pub(super) enum End<'m> {
    Return(&'m Operand),
    Tail(&'m Callee, &'m [Operand]),
    Goto(usize, &'m [Operand]),
    Branch(&'m Operand, usize, usize),
    /// Cases with one target are one case. Without a default the last case
    /// is taken when no other is.
    Switch(&'m Operand, Vec<(Vec<u64>, usize)>, Option<usize>),
    Panic(PanicKind, Option<&'m Operand>, StrId),
    Unreachable,
}

impl End<'_> {
    /// The targets of its jumps, one per place.
    fn targets(&self) -> Vec<usize> {
        match self {
            Self::Goto(t, _) => vec![*t],
            Self::Branch(_, a, b) => vec![*a, *b],
            Self::Switch(_, cases, default) => cases
                .iter()
                .map(|(_, t)| *t)
                .chain(default.iter().copied())
                .collect(),
            Self::Return(_) | Self::Tail(..) | Self::Panic(..) | Self::Unreachable => Vec::new(),
        }
    }

    /// The operands it reads.
    fn operands(&self) -> Vec<&Operand> {
        match self {
            Self::Return(op) | Self::Branch(op, ..) | Self::Switch(op, ..) => vec![op],
            Self::Tail(_, args) | Self::Goto(_, args) => args.iter().collect(),
            Self::Panic(_, message, _) => message.iter().copied().collect(),
            Self::Unreachable => Vec::new(),
        }
    }
}

/// A block.
#[derive(Debug)]
pub(super) struct Node<'m> {
    pub(super) source: usize,
    pub(super) params: Vec<usize>,
    pub(super) steps: Vec<Step<'m>>,
    pub(super) end: End<'m>,
    pub(super) end_at: At,
    pub(super) end_pad: Option<BlockId>,
}

/// How a node is reached.
#[derive(Clone, Debug, Default)]
pub(super) struct Place {
    /// Its number in reverse postorder; `None` for a copied or unreachable
    /// node.
    number: Option<usize>,
    /// The node that dominates it directly.
    parent: usize,
    /// The nodes that it dominates directly and that several jumps reach,
    /// in reverse postorder.
    pub(super) joins: Vec<usize>,
    /// How many jumps reach it from before.
    entries: usize,
    /// Whether it is the first node of a loop.
    pub(super) is_loop: bool,
    /// The innermost loop around it, its own included.
    around: Option<usize>,
    /// For the first node of a loop, the loop around that.
    outer: Option<usize>,
    /// Whether it is copied to each jump to it.
    pub(super) copied: bool,
}

/// Where a local is read.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Reads {
    pub(super) count: u32,
    /// The node of the last read.
    pub(super) node: usize,
}

#[derive(Debug)]
pub(super) struct Cfg<'m> {
    pub(super) sources: Vec<Source<'m>>,
    pub(super) locals: Vec<&'m LocalDecl>,
    pub(super) nodes: Vec<Node<'m>>,
    pub(super) places: Vec<Place>,
    pub(super) reads: Vec<Reads>,
    /// The local that a parameter always is.
    aliases: Vec<Option<usize>>,
    /// The locals that are the address of a field.
    holes: Vec<bool>,
    /// The parameters that a jump back gives another value.
    changing: Vec<bool>,
    /// The locals that some unwinding releases.
    pinned: Vec<bool>,
    /// The node that defines each local.
    homes: Vec<Option<usize>>,
    /// The first node.
    pub(super) entry: usize,
    /// Whether every loop has one entry, so that structured code can have
    /// the same form.
    pub(super) reducible: bool,
}

fn missing(what: &str) -> Ice {
    Ice::new(format!("the JS emitter found no {what}"))
}

impl<'m> Cfg<'m> {
    /// The graph of `f`. [`Cfg::analyze`] must follow.
    pub(super) fn new(cx: &Unit<'m>, f: &'m Function) -> Result<Self, Ice> {
        let mut cfg = Self {
            sources: Vec::new(),
            locals: Vec::new(),
            nodes: Vec::new(),
            places: Vec::new(),
            reads: Vec::new(),
            aliases: Vec::new(),
            holes: Vec::new(),
            changing: Vec::new(),
            pinned: Vec::new(),
            homes: Vec::new(),
            entry: 0,
            reducible: true,
        };
        cfg.add(f);
        let mut source = 0;
        while let Some(f) = cfg.sources.get(source).map(|s| s.f) {
            for block in &f.blocks {
                let node = cfg.node(cx, source, block)?;
                cfg.nodes.push(node);
            }
            source = source.saturating_add(1);
        }
        // The entry of a function that is jumped to takes the parameters.
        for n in 0..cfg.sources.len() {
            let s = cfg.sources.get(n).ok_or_else(|| missing("function"))?;
            let entry = s.blocks;
            let is_target = n > 0
                || cfg
                    .nodes
                    .iter()
                    .any(|node| matches!(node.end, End::Goto(t, _) if t == entry));
            if is_target {
                let own = usize::from(s.f.key.is_uniform());
                let params = s.f.params.iter().skip(own).map(|&p| s.local(p)).collect();
                cfg.nodes
                    .get_mut(entry)
                    .ok_or_else(|| missing("entry"))?
                    .params = params;
            }
        }
        cfg.aliases = vec![None; cfg.locals.len()];
        cfg.holes = vec![false; cfg.locals.len()];
        cfg.find_aliases(f);
        cfg.find_holes();
        Ok(cfg)
    }

    /// Adds the function `f`, and gives its number.
    fn add(&mut self, f: &'m Function) -> usize {
        let blocks = self
            .sources
            .last()
            .map_or(0, |s| s.blocks.saturating_add(s.f.blocks.len()));
        self.sources.push(Source {
            f,
            locals: self.locals.len(),
            blocks,
        });
        self.locals.extend(f.locals.iter());
        self.sources.len().saturating_sub(1)
    }

    fn node(
        &mut self,
        cx: &Unit<'m>,
        source: usize,
        block: &'m cheby_mir::Block,
    ) -> Result<Node<'m>, Ice> {
        let s = self
            .sources
            .get(source)
            .ok_or_else(|| missing("function"))?;
        let f = s.f;
        let target = |b: BlockId| s.blocks.saturating_add(b.index());
        let at = |n: usize| {
            let pos = f.positions.get(*block.pos.get(n)?)?;
            Some((pos.line, pos.column))
        };
        let steps = block
            .stmts
            .iter()
            .enumerate()
            .map(|(n, stmt)| Step {
                stmt,
                at: at(n),
                pad: block.unwind_target(n),
            })
            .collect();
        let params = block.params.iter().map(|&p| s.local(p)).collect();
        let entry = s.blocks;
        // The running function value of a closure.
        let own = f.params.first().filter(|_| f.key.is_uniform());
        let end = match &block.term {
            Terminator::Return(op) => End::Return(op),
            Terminator::TailCall { callee, args } => {
                if let Some(own) = own {
                    // A closure that calls itself with what it captured. The
                    // value itself is no parameter of the loop.
                    match (callee, args.split_first()) {
                        (Callee::Indirect(l), _) if l == own => End::Goto(entry, args),
                        (Callee::Code(key), Some((Operand::Local(l), rest)))
                            if *key == f.key && l == own =>
                        {
                            End::Goto(entry, rest)
                        }
                        _ => self.tail(cx, callee, args)?,
                    }
                } else if calls_itself(callee, f.key) {
                    End::Goto(entry, args)
                } else {
                    self.tail(cx, callee, args)?
                }
            }
            Terminator::Goto { target: t, args } => End::Goto(target(*t), args),
            Terminator::Branch { cond, then_, else_ } => {
                End::Branch(cond, target(*then_), target(*else_))
            }
            Terminator::Switch { on, cases, default } => {
                let mut grouped: Vec<(Vec<u64>, usize)> = Vec::new();
                for &(value, t) in cases {
                    let t = target(t);
                    match grouped.iter_mut().find(|(_, g)| *g == t) {
                        Some((values, _)) => values.push(value),
                        None => grouped.push((vec![value], t)),
                    }
                }
                let default = default.map(target);
                // A case that the default covers is no case.
                grouped.retain(|(_, t)| Some(*t) != default);
                End::Switch(on, grouped, default)
            }
            Terminator::Panic { kind, message, loc } => End::Panic(*kind, message.as_ref(), *loc),
            Terminator::Unreachable | Terminator::Resume => End::Unreachable,
        };
        Ok(Node {
            source,
            params,
            steps,
            end,
            end_at: at(block.stmts.len()),
            end_pad: block.unwind_target(block.stmts.len()),
        })
    }

    /// Every parameter of a node with the argument of each jump to it.
    pub(super) fn arguments(&self) -> Vec<(usize, usize, Option<usize>)> {
        let mut out = Vec::new();
        for (n, node) in self.nodes.iter().enumerate() {
            if let End::Goto(t, args) = node.end
                && let Some(to) = self.nodes.get(t)
            {
                for (&p, op) in to.params.iter().zip(args) {
                    let arg = op.local().map(|l| self.local(node.source, l));
                    out.push((n, p, arg));
                }
            }
        }
        out
    }

    /// Finds the parameters that are one other local at every jump, such as
    /// those that a loop passes on. `f` is the function itself, whose
    /// parameters its callers give.
    fn find_aliases(&mut self, f: &Function) {
        let own: Vec<usize> = f.params.iter().map(|&p| self.local(0, p)).collect();
        loop {
            let mut only: Vec<Option<usize>> = vec![None; self.locals.len()];
            let mut mixed = vec![false; self.locals.len()];
            for (_, p, arg) in self.arguments() {
                let (Some(one), Some(many)) = (only.get_mut(p), mixed.get_mut(p)) else {
                    continue;
                };
                match (arg, *one) {
                    (Some(a), _) if a == p => {}
                    (Some(a), None) => *one = Some(a),
                    (Some(a), Some(b)) if a == b => {}
                    _ => *many = true,
                }
            }
            let mut found = false;
            for (p, (one, many)) in only.into_iter().zip(mixed).enumerate() {
                if let Some(one) = one
                    && !many
                    && !own.contains(&p)
                    && let Some(alias) = self.aliases.get_mut(p)
                    && alias.is_none()
                {
                    *alias = Some(one);
                    found = true;
                    // The next may be of this one.
                    break;
                }
            }
            if !found {
                return;
            }
        }
    }

    /// Finds the locals that are addresses.
    fn find_holes(&mut self) {
        let mut found = Vec::new();
        for node in &self.nodes {
            for step in &node.steps {
                if let Stmt::Assign {
                    dst,
                    value: Rvalue::HoleAddr { .. },
                } = step.stmt
                {
                    found.push(self.local(node.source, *dst));
                }
            }
        }
        let arguments = self.arguments();
        while let Some(l) = found.pop() {
            if let Some(h) = self.holes.get_mut(l)
                && !std::mem::replace(h, true)
            {
                found.extend(
                    arguments
                        .iter()
                        .filter(|(_, _, arg)| *arg == Some(l))
                        .map(|&(_, p, _)| p),
                );
            }
        }
    }

    pub(super) fn is_hole(&self, l: usize) -> bool {
        self.holes.get(l).copied().unwrap_or(false)
    }

    /// Whether the parameter `p` is another local ([`Cfg::local`]).
    pub(super) fn is_alias(&self, p: usize) -> bool {
        self.aliases.get(p).is_some_and(Option::is_some)
    }

    /// Whether a jump back gives the parameter `p` another value.
    pub(super) fn changes(&self, p: usize) -> bool {
        self.changing.get(p).copied().unwrap_or(false)
    }

    /// A tail call of another function. The loop of a call modulo cons becomes
    /// a part of the graph.
    fn tail(
        &mut self,
        cx: &Unit<'m>,
        callee: &'m Callee,
        args: &'m [Operand],
    ) -> Result<End<'m>, Ice> {
        let Callee::Code(key @ FnKey::ModCons { .. }) = callee else {
            return Ok(End::Tail(callee, args));
        };
        let known = self.sources.iter().position(|s| s.f.key == *key);
        let n = match known {
            Some(n) => n,
            None => self.add(cx.function_of(*key)?),
        };
        let entry = self.sources.get(n).map_or(0, |s| s.blocks);
        Ok(End::Goto(entry, args))
    }

    /// The number of `local` of the MIR function `source`.
    pub(super) fn local(&self, source: usize, local: Local) -> usize {
        let mut l = self
            .sources
            .get(source)
            .map_or(usize::MAX, |s| s.local(local));
        while let Some(&Some(other)) = self.aliases.get(l) {
            l = other;
        }
        l
    }

    /// The MIR function `source`.
    pub(super) fn source(&self, source: usize) -> Result<&'m Function, Ice> {
        self.sources
            .get(source)
            .map(|s| s.f)
            .ok_or_else(|| missing("function"))
    }

    pub(super) fn node_at(&self, n: usize) -> Result<&Node<'m>, Ice> {
        self.nodes.get(n).ok_or_else(|| missing("block"))
    }

    pub(super) fn place(&self, n: usize) -> Result<&Place, Ice> {
        self.places.get(n).ok_or_else(|| missing("block"))
    }

    fn place_mut(&mut self, n: usize) -> Result<&mut Place, Ice> {
        self.places.get_mut(n).ok_or_else(|| missing("block"))
    }

    /// Drops the counts of locals that `counts` does not name and the code
    /// that nothing needs, and finds how the nodes are reached and where the
    /// locals are read.
    pub(super) fn analyze(&mut self, counts: &[bool]) -> Result<(), Ice> {
        for n in 0..self.nodes.len() {
            let source = self.node_at(n)?.source;
            let offset = self.sources.get(source).map_or(0, |s| s.locals);
            if let Some(node) = self.nodes.get_mut(n) {
                node.steps.retain(|s| match s.stmt {
                    Stmt::Dup(l) | Stmt::Drop(l) => counts
                        .get(offset.saturating_add(l.index()))
                        .copied()
                        .unwrap_or(false),
                    Stmt::Assign { .. } | Stmt::Eval(_) | Stmt::DropKeep { .. } => true,
                    Stmt::ClearUnwind => false,
                });
            }
        }
        self.skip_unreachable();
        self.join_lines()?;
        self.places = vec![Place::default(); self.nodes.len()];
        self.choose_copies()?;
        self.order()?;
        self.find_changing()?;
        self.remove_dead()
    }

    /// Takes the nodes that cannot be reached out of the branches.
    fn skip_unreachable(&mut self) {
        let never: Vec<bool> = self
            .nodes
            .iter()
            .map(|n| n.steps.is_empty() && matches!(n.end, End::Unreachable))
            .collect();
        let is_never = |t: usize| never.get(t).copied().unwrap_or(false);
        for node in &mut self.nodes {
            if let End::Switch(_, cases, default) = &mut node.end {
                cases.retain(|(_, t)| !is_never(*t));
                if default.is_some_and(is_never) {
                    *default = None;
                }
            }
            let only = match &node.end {
                End::Branch(_, a, b) if a == b || is_never(*b) => Some(*a),
                End::Branch(_, a, b) if is_never(*a) => Some(*b),
                End::Switch(_, cases, default) => match (cases.as_slice(), default) {
                    ([], Some(t)) | ([(_, t)], None) => Some(*t),
                    _ => None,
                },
                End::Branch(..)
                | End::Return(_)
                | End::Tail(..)
                | End::Goto(..)
                | End::Panic(..)
                | End::Unreachable => None,
            };
            if let Some(t) = only {
                node.end = End::Goto(t, &[]);
            }
        }
    }

    /// How many jumps of reachable nodes reach each node.
    fn jumps(&self) -> Result<Vec<usize>, Ice> {
        let mut jumps = vec![0_usize; self.nodes.len()];
        let mut seen = vec![false; self.nodes.len()];
        let mut work = vec![self.entry];
        while let Some(n) = work.pop() {
            let Some(flag) = seen.get_mut(n) else {
                continue;
            };
            if std::mem::replace(flag, true) {
                continue;
            }
            for t in self.node_at(n)?.end.targets() {
                if let Some(j) = jumps.get_mut(t) {
                    *j = j.saturating_add(1);
                }
                work.push(t);
            }
        }
        Ok(jumps)
    }

    /// Makes a node and the only one that jumps to it one node, so that a
    /// value has its reader beside it.
    fn join_lines(&mut self) -> Result<(), Ice> {
        let jumps = self.jumps()?;
        for n in 0..self.nodes.len() {
            if jumps.get(n) == Some(&0) && n != self.entry {
                continue;
            }
            while let End::Goto(t, _) = self.node_at(n)?.end {
                let to = self.node_at(t)?;
                let is_line = t != n
                    && t != self.entry
                    && jumps.get(t) == Some(&1)
                    && to.source == self.node_at(n)?.source
                    && to.params.iter().all(|&p| self.is_alias(p));
                if !is_line {
                    break;
                }
                let (end, end_at, end_pad) = (to.end.clone(), to.end_at, to.end_pad);
                let node = self.nodes.get_mut(t).ok_or_else(|| missing("block"))?;
                let steps = std::mem::take(&mut node.steps);
                node.end = End::Unreachable;
                let node = self.nodes.get_mut(n).ok_or_else(|| missing("block"))?;
                node.steps.extend(steps);
                (node.end, node.end_at, node.end_pad) = (end, end_at, end_pad);
            }
        }
        Ok(())
    }

    /// Marks the nodes that are copied to each jump to them.
    fn choose_copies(&mut self) -> Result<(), Ice> {
        let jumps = self.jumps()?;
        // A copy has variables of its own, so nothing else may read them.
        let mut outside = vec![false; self.locals.len()];
        for n in 0..self.nodes.len() {
            for (l, _) in self.reads_of(n)? {
                if !self.node_at(n)?.params.contains(&l)
                    && let Some(o) = outside.get_mut(l)
                {
                    *o = true;
                }
            }
        }
        let is_outside = |l: &usize| outside.get(*l).copied().unwrap_or(false);
        for n in 0..self.nodes.len() {
            let node = self.node_at(n)?;
            let work = node
                .steps
                .iter()
                .filter(|s| !rvalue::is_free(s.stmt))
                .count();
            let small = match &node.end {
                End::Return(_) | End::Panic(..) | End::Unreachable => work <= 1,
                End::Tail(..) => work == 0,
                End::Goto(t, _) => {
                    node.steps.is_empty() && *t != n && !node.params.iter().any(is_outside)
                }
                End::Branch(..) | End::Switch(..) => false,
            };
            let copied = small && n != self.entry && jumps.get(n).copied().unwrap_or(0) > 1;
            self.place_mut(n)?.copied = copied;
        }
        // A ring of nodes that only jump would be copied for ever.
        for n in 0..self.nodes.len() {
            let mut at = n;
            for _ in 0..self.nodes.len() {
                if !self.place(at)?.copied {
                    break;
                }
                let End::Goto(t, _) = self.node_at(at)?.end else {
                    break;
                };
                at = t;
                if at == n {
                    self.place_mut(n)?.copied = false;
                }
            }
        }
        Ok(())
    }

    fn find_changing(&mut self) -> Result<(), Ice> {
        self.changing = vec![false; self.locals.len()];
        for (n, p, arg) in self.arguments() {
            let End::Goto(to, _) = self.node_at(n)?.end else {
                continue;
            };
            // Where a copied node is, is not known here.
            let back =
                self.place(to)?.is_loop && (self.place(n)?.copied || self.goes_back(n, to)?);
            if back
                && arg != Some(p)
                && let Some(c) = self.changing.get_mut(p)
            {
                *c = true;
            }
        }
        Ok(())
    }

    /// The nodes that `n` jumps to, one per jump, through copied ones.
    fn next(&self, n: usize) -> Result<Vec<usize>, Ice> {
        let mut out = Vec::new();
        let mut work = self.node_at(n)?.end.targets();
        work.reverse();
        while let Some(t) = work.pop() {
            if self.place(t)?.copied {
                let mut more = self.node_at(t)?.end.targets();
                more.reverse();
                work.extend(more);
            } else {
                out.push(t);
            }
        }
        Ok(out)
    }

    /// Orders the nodes and finds dominators, joins and loops.
    fn order(&mut self) -> Result<(), Ice> {
        // Postorder, without recursion: a node is done when its successors
        // are.
        let mut post = Vec::new();
        let mut seen = vec![false; self.nodes.len()];
        let mut work = vec![(self.entry, self.next(self.entry)?)];
        if let Some(s) = seen.get_mut(self.entry) {
            *s = true;
        }
        while let Some((n, rest)) = work.last_mut() {
            // The last successor first, so that the order follows the source.
            let Some(t) = rest.pop() else {
                post.push(*n);
                work.pop();
                continue;
            };
            let Some(flag) = seen.get_mut(t) else {
                return Err(missing("block"));
            };
            if !std::mem::replace(flag, true) {
                let next = self.next(t)?;
                work.push((t, next));
            }
        }
        post.reverse();
        let order = post;
        for (number, &n) in order.iter().enumerate() {
            self.place_mut(n)?.number = Some(number);
        }
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); self.nodes.len()];
        for &n in &order {
            for t in self.next(n)? {
                preds.get_mut(t).ok_or_else(|| missing("block"))?.push(n);
            }
        }
        self.dominators(&order, &preds)?;
        for &n in &order {
            let number = self.place(n)?.number;
            let (back, entries): (Vec<usize>, Vec<usize>) = preds
                .get(n)
                .ok_or_else(|| missing("block"))?
                .iter()
                .partition(|&&p| self.places.get(p).is_some_and(|p| p.number >= number));
            let mut is_loop = false;
            for &p in &back {
                if self.dominates(n, p)? {
                    is_loop = true;
                } else {
                    self.reducible = false;
                }
            }
            let place = self.place_mut(n)?;
            place.entries = entries.len();
            place.is_loop = is_loop;
            if is_loop {
                // The loops around `n` are known: their first nodes come
                // before it.
                place.outer = place.around;
                self.mark_loop(n, &back, &preds)?;
            }
        }
        for &n in &order {
            let place = self.place(n)?;
            if place.entries > 1 {
                let parent = place.parent;
                self.place_mut(parent)?.joins.push(n);
            }
        }
        Ok(())
    }

    /// Cooper, Harvey and Kennedy's dominators.
    fn dominators(&mut self, order: &[usize], preds: &[Vec<usize>]) -> Result<(), Ice> {
        let mut known = vec![false; self.nodes.len()];
        self.place_mut(self.entry)?.parent = self.entry;
        if let Some(k) = known.get_mut(self.entry) {
            *k = true;
        }
        let mut changed = true;
        while changed {
            changed = false;
            for &n in order.iter().skip(1) {
                let mut parent: Option<usize> = None;
                for &p in preds.get(n).map_or(&[][..], Vec::as_slice) {
                    if known.get(p).copied().unwrap_or(false) {
                        parent = Some(match parent {
                            None => p,
                            Some(q) => self.common(p, q)?,
                        });
                    }
                }
                let parent = parent.ok_or_else(|| missing("way to a block"))?;
                let was = known.get(n).copied().unwrap_or(false);
                if !was || self.place(n)?.parent != parent {
                    self.place_mut(n)?.parent = parent;
                    if let Some(k) = known.get_mut(n) {
                        *k = true;
                    }
                    changed = true;
                }
            }
        }
        Ok(())
    }

    /// The last node that dominates both `a` and `b`.
    fn common(&self, mut a: usize, mut b: usize) -> Result<usize, Ice> {
        while a != b {
            let (x, y) = (self.place(a)?, self.place(b)?);
            if x.number > y.number {
                a = x.parent;
            } else {
                b = y.parent;
            }
        }
        Ok(a)
    }

    fn dominates(&self, a: usize, mut b: usize) -> Result<bool, Ice> {
        let number = self.place(a)?.number;
        while self.place(b)?.number > number {
            b = self.place(b)?.parent;
        }
        Ok(a == b)
    }

    /// Notes the loop `first` for the nodes that reach its jumps back.
    fn mark_loop(&mut self, first: usize, back: &[usize], preds: &[Vec<usize>]) -> Result<(), Ice> {
        self.place_mut(first)?.around = Some(first);
        let mut work = back.to_vec();
        let number = self.place(first)?.number;
        while let Some(n) = work.pop() {
            let place = self.place_mut(n)?;
            if place.around == Some(first) || place.number < number {
                continue;
            }
            place.around = Some(first);
            work.extend(preds.get(n).map_or(&[][..], Vec::as_slice));
        }
        Ok(())
    }

    /// Whether a value of `home` may be computed in `reader` instead, which
    /// is in no loop that `home` is outside of.
    pub(super) fn may_move(&self, home: usize, reader: usize) -> Result<bool, Ice> {
        if home == reader {
            return Ok(true);
        }
        let to = self.place(reader)?.around;
        let mut from = self.place(home)?.around;
        loop {
            if from == to {
                return Ok(true);
            }
            match from {
                None => return Ok(false),
                Some(l) => from = self.place(l)?.outer,
            }
        }
    }

    /// Whether the jump from `from` to `to` goes back.
    pub(super) fn goes_back(&self, from: usize, to: usize) -> Result<bool, Ice> {
        Ok(self.place(to)?.is_loop && self.place(from)?.number >= self.place(to)?.number)
    }

    /// Whether several jumps reach `n` from before.
    pub(super) fn is_join(&self, n: usize) -> Result<bool, Ice> {
        Ok(self.place(n)?.entries > 1)
    }

    /// Whether `n` is in the code: it is reached, or copied from a node that
    /// is.
    fn is_used(&self, n: usize) -> bool {
        self.places
            .get(n)
            .is_some_and(|p| p.number.is_some() || p.copied)
    }

    /// The locals that `n` reads, each with the parameter that it gives a
    /// value when a jump passes it. One that a parameter already is, is not
    /// read by the jump.
    fn reads_of(&self, n: usize) -> Result<Vec<(usize, Option<usize>)>, Ice> {
        let node = self.node_at(n)?;
        let mut out = Vec::new();
        for s in &node.steps {
            for l in rvalue::locals_of(s.stmt) {
                out.push((self.local(node.source, l), None));
            }
        }
        if let End::Tail(Callee::Indirect(f), _) = &node.end {
            out.push((self.local(node.source, *f), None));
        }
        let to = match node.end {
            End::Goto(t, _) => Some(self.node_at(t)?),
            End::Return(_)
            | End::Tail(..)
            | End::Branch(..)
            | End::Switch(..)
            | End::Panic(..)
            | End::Unreachable => None,
        };
        for (i, op) in node.end.operands().into_iter().enumerate() {
            let Operand::Local(l) = op else {
                continue;
            };
            let l = self.local(node.source, *l);
            let param = to.and_then(|to| to.params.get(i)).copied();
            if param.is_none_or(|p| p != l && !self.is_alias(p)) {
                out.push((l, param));
            }
        }
        Ok(out)
    }

    /// Whether `l` is an object that is made with a field left open.
    pub(super) fn is_open(&self, l: usize) -> bool {
        self.nodes.iter().any(|node| {
            node.steps.iter().any(|step| {
                matches!(
                    step.stmt,
                    Stmt::Assign { value: Rvalue::HoleAddr { base, .. }, .. }
                        if self.local(node.source, *base) == l
                )
            })
        })
    }

    /// The locals that an unwinding through `pad` releases, in order.
    pub(super) fn released(&self, source: usize, pad: Option<BlockId>) -> Result<Vec<usize>, Ice> {
        let mut out = Vec::new();
        let first = self.sources.get(source).map_or(0, |s| s.blocks);
        let mut next = pad.map(|b| first.saturating_add(b.index()));
        while let Some(n) = next {
            let node = self.node_at(n)?;
            for s in &node.steps {
                let Stmt::Drop(l) = s.stmt else {
                    return Err(Ice::new("a pad does more than release"));
                };
                out.push(self.local(node.source, *l));
            }
            next = None;
            if let End::Goto(t, _) = node.end {
                next = Some(t);
            }
        }
        Ok(out)
    }

    /// Finds the locals that some unwinding releases. They are read by it, so
    /// each has a variable.
    fn find_pinned(&mut self) -> Result<(), Ice> {
        let mut found = Vec::new();
        for n in 0..self.nodes.len() {
            if !self.is_used(n) {
                continue;
            }
            let node = self.node_at(n)?;
            for s in &node.steps {
                if s.pad.is_some() && rvalue::may_throw(s.stmt) {
                    found.extend(self.released(node.source, s.pad)?);
                }
            }
            found.extend(self.released(node.source, node.end_pad)?);
        }
        self.pinned = vec![false; self.locals.len()];
        for l in found {
            if let (Some(p), Some(r)) = (self.pinned.get_mut(l), self.reads.get_mut(l)) {
                *p = true;
                r.count = r.count.saturating_add(2);
            }
        }
        Ok(())
    }

    /// Whether some unwinding releases anything.
    pub(super) fn releases(&self) -> bool {
        self.pinned.contains(&true)
    }

    /// Whether some unwinding releases `l`.
    pub(super) fn is_pinned(&self, l: usize) -> bool {
        self.pinned.get(l).copied().unwrap_or(false)
    }

    /// How often each node is jumped to in the text, where a copied node is
    /// written once per jump to it.
    fn written_jumps(&self) -> Result<Vec<u32>, Ice> {
        let mut jumps = vec![0_u32; self.nodes.len()];
        for n in 0..self.nodes.len() {
            if self.place(n)?.number.is_some() {
                let mut work = self.node_at(n)?.end.targets();
                while let Some(t) = work.pop() {
                    if let Some(j) = jumps.get_mut(t) {
                        *j = j.saturating_add(1);
                    }
                    if self.place(t)?.copied {
                        work.extend(self.node_at(t)?.end.targets());
                    }
                }
            }
        }
        Ok(jumps)
    }

    /// Finds the home of each local, and gives the node and the step that
    /// define it, if it is no parameter.
    fn find_homes(&mut self) -> Vec<Option<(usize, usize)>> {
        self.homes = vec![None; self.locals.len()];
        let mut steps: Vec<Option<(usize, usize)>> = vec![None; self.locals.len()];
        for (n, node) in self.nodes.iter().enumerate() {
            for &p in &node.params {
                if let Some(h) = self.homes.get_mut(p) {
                    *h = Some(n);
                }
            }
            for (i, s) in node.steps.iter().enumerate() {
                if let Stmt::Assign { dst, .. } = s.stmt {
                    let l = self.local(node.source, *dst);
                    if let (Some(h), Some(s)) = (self.homes.get_mut(l), steps.get_mut(l)) {
                        *h = Some(n);
                        *s = Some((n, i));
                    }
                }
            }
        }
        steps
    }

    /// Counts the reads of each local and removes the steps whose result
    /// nothing reads and that do nothing else.
    fn remove_dead(&mut self) -> Result<(), Ice> {
        let jumps = self.written_jumps()?;
        let steps = self.find_homes();
        let mut params: Vec<Vec<usize>> = vec![Vec::new(); self.locals.len()];
        self.reads = vec![Reads::default(); self.locals.len()];
        for n in 0..self.nodes.len() {
            if !self.is_used(n) {
                continue;
            }
            let read = self.reads_of(n)?;
            let node = self.node_at(n)?;
            for &(l, to) in &read {
                if let Some(to) = to
                    && let Some(list) = params.get_mut(to)
                {
                    list.push(l);
                }
            }
            let copies = if self.place(n)?.copied {
                let jumps = jumps.get(n).copied().unwrap_or(1);
                // The jump may be in a loop, where a value is not moved to.
                if matches!(node.end, End::Goto(..)) {
                    jumps.max(2)
                } else {
                    jumps
                }
            } else {
                1
            };
            for (l, _) in read {
                let own = self.homes.get(l).copied().flatten() == Some(n);
                if let Some(r) = self.reads.get_mut(l) {
                    r.count = r.count.saturating_add(if own { 1 } else { copies });
                    r.node = n;
                }
            }
        }
        self.find_pinned()?;
        let mut dead: Vec<usize> = (0..self.locals.len())
            .filter(|&l| self.reads.get(l).is_some_and(|r| r.count == 0))
            .collect();
        let mut gone = vec![false; self.locals.len()];
        while let Some(l) = dead.pop() {
            let Some(flag) = gone.get_mut(l) else {
                continue;
            };
            if *flag {
                continue;
            }
            let mut lost: Vec<usize> = std::mem::take(params.get_mut(l).unwrap_or(&mut Vec::new()));
            let mut weight = 1;
            if let Some(&Some((n, i))) = steps.get(l) {
                let node = self.node_at(n)?;
                if !self.is_used(n) {
                    continue;
                }
                let Some(step) = node.steps.get(i) else {
                    continue;
                };
                if !rvalue::is_removable(step.stmt) {
                    continue;
                }
                lost.extend(
                    rvalue::locals_of(step.stmt)
                        .into_iter()
                        .map(|l| self.local(node.source, l)),
                );
                if self.place(n)?.copied {
                    weight = jumps.get(n).copied().unwrap_or(1);
                }
                *flag = true;
            } else if !lost.is_empty() {
                // The jumps still pass a value, which costs nothing when its
                // own definition goes.
                *flag = true;
            }
            for x in lost {
                // As it was counted: once in the node that defines `x`, by
                // a step or as a parameter, and once per copy elsewhere.
                let own = self.homes.get(x).copied().flatten();
                let here = steps.get(l).copied().flatten().map(|(n, _)| n);
                let by = if own.is_some() && own == here {
                    1
                } else {
                    weight
                };
                if let Some(r) = self.reads.get_mut(x) {
                    r.count = r.count.saturating_sub(by);
                    if r.count == 0 {
                        dead.push(x);
                    }
                }
            }
        }
        self.remove_steps(&gone)
    }

    /// Removes the steps that define the locals in `gone`.
    fn remove_steps(&mut self, gone: &[bool]) -> Result<(), Ice> {
        for n in 0..self.nodes.len() {
            let offset = self
                .sources
                .get(self.node_at(n)?.source)
                .map_or(0, |s| s.locals);
            if let Some(node) = self.nodes.get_mut(n) {
                node.steps.retain(|s| match s.stmt {
                    Stmt::Assign { dst, .. } => {
                        let l = offset.saturating_add(dst.index());
                        !(gone.get(l).copied().unwrap_or(false) && rvalue::is_removable(s.stmt))
                    }
                    Stmt::Eval(_)
                    | Stmt::Dup(_)
                    | Stmt::Drop(_)
                    | Stmt::DropKeep { .. }
                    | Stmt::ClearUnwind => true,
                });
            }
        }
        Ok(())
    }

    /// The holes of the calls modulo cons: the layout and the field of each,
    /// without repetition.
    pub(super) fn holes(&self) -> Vec<(cheby_mir::LayoutRef, u32)> {
        let mut out = Vec::new();
        for step in self.nodes.iter().flat_map(|n| &n.steps) {
            if let Stmt::Assign {
                value: Rvalue::HoleAddr { layout, field, .. },
                ..
            } = step.stmt
                && !out.contains(&(*layout, *field))
            {
                out.push((*layout, *field));
            }
        }
        out
    }
}

impl Source<'_> {
    fn local(&self, l: Local) -> usize {
        self.locals.saturating_add(l.index())
    }
}

/// Whether a tail call of `callee` in the function `key` is one of itself.
pub(super) fn calls_itself(callee: &Callee, key: FnKey) -> bool {
    match callee {
        Callee::Direct(def) | Callee::Borrowing(def, _) => key == FnKey::Item(*def),
        Callee::Code(k) => *k == key,
        Callee::Indirect(_) => false,
    }
}

/// The top-level function that `callee` is, if it is one.
pub(super) fn direct(callee: &Callee) -> Option<DefId> {
    callee.direct()
}
