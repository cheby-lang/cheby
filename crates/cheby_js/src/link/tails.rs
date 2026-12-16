//! Which tail calls bounce (D-2282, js-backend.md §5).
//!
//! A tail call that **bounces** stores the function and its arguments and
//! returns the marker `$T` to a caller further down, which then makes the
//! call. Every other tail call is a plain call, which keeps its frame.
//!
//! # The graph
//!
//! Its nodes are the functions of the program, the parameters of the items
//! and, for each number of arguments, "a function out of data". An edge leads
//! from a function to what it tail-calls, and these edges are the **calls**.
//! The other edges are **flows** and say what a node may stand for: a
//! parameter for the values passed to it anywhere, data for each function
//! that escaped into it, a dictionary for the functions in it.
//!
//! # The rule
//!
//! A loop made of tail calls runs through a cycle of the graph, because the
//! program has finitely many functions, and every real call follows a path of
//! one call and some flows. So it is enough that the calls that do *not*
//! bounce close no cycle: then a chain of them visits no function twice, and
//! the stack grows by at most one frame per function of the cycle (§5.15.3).
//!
//! One call per cycle is enough for that. The nodes are put in an order in
//! which every flow goes forward, as far as flows do not close a cycle among
//! themselves, and a call inside a strongly connected part bounces when it
//! does not go forward. A cycle has at least one call, and cannot go forward
//! all the way round, so one of its calls bounces. In `even` and `odd`, which
//! call each other, only one of the two bounces.
//!
//! # Recursion
//!
//! With the calls that are in no tail position as well, the same graph says
//! which functions can be on the stack more than once. Only those can fill it,
//! so only their locations are in the output, for the report of a stack
//! overflow (D-2277).

use cheby_iface::Ice;

use super::analysis::{Analysis, Arities, callee_atoms, escaped, first_arity, held};
use super::graph::{ItemId, Program, at, at_mut, number};
use crate::record::{Atom, Callee, ItemKind};

/// Where a node is in the graph.
type Node = u32;

/// The result: which calls bounce, and which functions may hand a bounced
/// call to their callers.
#[derive(Debug)]
pub(super) struct Tails {
    /// The first function node of each item, by [`ItemId`].
    funcs: Vec<Node>,
    /// The first parameter node of each item.
    params: Vec<Node>,
    /// The first node of data, by the number of arguments.
    data: Node,
    /// The first site of each item in `bounces`.
    sites: Vec<u32>,
    bounces: Vec<bool>,
    /// The nodes that may return the marker.
    marks: Vec<bool>,
    /// The items with a function that may call itself again.
    recurs: Vec<bool>,
}

#[derive(Clone, Copy, Debug)]
struct Edge {
    from: Node,
    to: Node,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// What a node may stand for.
    Flow,
    /// The tail call at this site.
    Tail(u32),
    /// A call in no tail position.
    Call,
}

impl Tails {
    /// Decides the tail calls of the items `reached`.
    pub(super) fn new(
        program: &Program<'_>,
        analysis: &Analysis,
        reached: &[ItemId],
    ) -> Result<Self, Ice> {
        let len = program.items.len();
        let mut this = Self {
            funcs: vec![0; len],
            params: vec![0; len],
            data: 0,
            sites: vec![0; len],
            bounces: Vec::new(),
            marks: Vec::new(),
            recurs: vec![false; len],
        };
        let (mut nodes, mut sites) = (0_u32, 0_u32);
        for &id in reached {
            let body = program.body(id)?;
            *at_mut(&mut this.funcs, id.0)? = nodes;
            nodes = nodes.saturating_add(number(body.funcs.len().max(1)));
            *at_mut(&mut this.params, id.0)? = nodes;
            nodes = nodes.saturating_add(number(program.entry(id)?.item.params.len()));
            *at_mut(&mut this.sites, id.0)? = sites;
            sites = sites.saturating_add(number(body.sites.len()));
        }
        this.data = nodes;
        nodes = nodes.saturating_add(Arities::COUNT);
        this.bounces = vec![false; usize::try_from(sites).unwrap_or(0)];

        let mut edges = Edges {
            program,
            analysis,
            tails: &this,
            list: Vec::new(),
        };
        for &id in reached {
            edges.item(id)?;
        }
        let edges = edges.list;
        this.find_recursion(program, reached, nodes, &edges)?;

        let all = Graph::new(nodes, &edges, |e| e.kind != Kind::Call);
        let (parts, finished) = components(&all, &(0..nodes).collect::<Vec<_>>())?;
        let flows = Graph::new(nodes, &edges, |e| e.kind == Kind::Flow);
        // Components are numbered from the last to the first, so a flow never
        // goes to a higher number. With the order in which the whole graph
        // finished, a chain of calls mostly does the same.
        let (order, _) = components(&flows, &finished)?;
        for edge in &edges {
            if let Kind::Tail(site) = edge.kind
                && at(&parts, edge.from)? == at(&parts, edge.to)?
                && at(&order, edge.to)? >= at(&order, edge.from)?
            {
                *at_mut(&mut this.bounces, site)? = true;
            }
        }
        this.marks = marks(nodes, &edges, &this.bounces)?;
        Ok(this)
    }

    fn find_recursion(
        &mut self,
        program: &Program<'_>,
        reached: &[ItemId],
        nodes: u32,
        edges: &[Edge],
    ) -> Result<(), Ice> {
        let calls = Graph::new(nodes, edges, |_| true);
        let (parts, _) = components(&calls, &(0..nodes).collect::<Vec<_>>())?;
        // A call inside a component lies on a cycle.
        let mut again = vec![false; usize::try_from(nodes).unwrap_or(0)];
        for edge in edges {
            if edge.kind != Kind::Flow && at(&parts, edge.from)? == at(&parts, edge.to)? {
                *at_mut(&mut again, edge.from)? = true;
            }
        }
        for &id in reached {
            let first = *at(&self.funcs, id.0)?;
            for n in 0..number(program.body(id)?.funcs.len()) {
                if *at(&again, first.saturating_add(n))? {
                    *at_mut(&mut self.recurs, id.0)? = true;
                }
            }
        }
        Ok(())
    }

    /// Whether the item `id`, or a function in it, may call itself again.
    pub(super) fn recurs(&self, id: ItemId) -> Result<bool, Ice> {
        at(&self.recurs, id.0).copied()
    }

    /// Whether the site `site` of the item `id` bounces.
    pub(super) fn bounces(&self, id: ItemId, site: u32) -> Result<bool, Ice> {
        at(&self.bounces, at(&self.sites, id.0)?.saturating_add(site)).copied()
    }

    /// Whether a call of the item `id` may return the marker.
    pub(super) fn item_marks(&self, id: ItemId) -> Result<bool, Ice> {
        at(&self.marks, *at(&self.funcs, id.0)?).copied()
    }

    /// Whether an indirect call of `known` with `arity` arguments may.
    pub(super) fn value_marks(
        &self,
        program: &Program<'_>,
        id: ItemId,
        known: &[Atom],
        arity: u32,
    ) -> Result<bool, Ice> {
        for atom in callee_atoms(known) {
            if let Some(node) = self.node(program, id, atom, arity)?
                && *at(&self.marks, node)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The node of a call of `atom` with `arity` arguments. `None` for a
    /// function of a JS file, which never bounces.
    fn node(
        &self,
        program: &Program<'_>,
        id: ItemId,
        atom: &Atom,
        arity: u32,
    ) -> Result<Option<Node>, Ice> {
        Ok(match atom {
            Atom::Param(n) => Some(
                if usize::try_from(*n)
                    .is_ok_and(|n| program.entry(id).is_ok_and(|e| n < e.item.params.len()))
                {
                    at(&self.params, id.0)?.saturating_add(*n)
                } else {
                    self.data_node(arity)
                },
            ),
            Atom::Func(n) => Some(at(&self.funcs, id.0)?.saturating_add(*n)),
            Atom::Item(symbol) | Atom::Partial(symbol, _) => match program.item(id, *symbol)? {
                Some(item) => Some(*at(&self.funcs, item.0)?),
                None => None,
            },
            Atom::Data => Some(self.data_node(arity)),
        })
    }

    fn data_node(&self, arity: u32) -> Node {
        self.data
            .saturating_add(arity.min(Arities::COUNT.saturating_sub(1)))
    }
}

/// The edges while they are collected.
struct Edges<'p, 'a> {
    program: &'p Program<'a>,
    analysis: &'p Analysis,
    tails: &'p Tails,
    list: Vec<Edge>,
}

impl Edges<'_, '_> {
    fn flow(&mut self, from: Node, to: Node) {
        if from != to {
            self.list.push(Edge {
                from,
                to,
                kind: Kind::Flow,
            });
        }
    }

    fn item(&mut self, id: ItemId) -> Result<(), Ice> {
        let body = self.program.body(id)?;
        let first = *at(&self.tails.funcs, id.0)?;
        let first_site = *at(&self.tails.sites, id.0)?;
        if self.program.entry(id)?.item.kind == ItemKind::Function {
            // As a value, the item takes data in its parameters.
            let facts = self.analysis.facts(id)?;
            let params = *at(&self.tails.params, id.0)?;
            if facts.as_value {
                for n in 0..number(facts.calls.len()) {
                    for arity in facts.called(n).iter() {
                        self.flow(params.saturating_add(n), self.tails.data_node(arity));
                    }
                }
            }
        }
        for (n, site) in (0_u32..).zip(&body.sites) {
            let from = first.saturating_add(site.func);
            let mut to = Vec::new();
            match &site.callee {
                Callee::Direct(callee) => {
                    let Some(callee) = self.program.item(id, *callee)? else {
                        continue;
                    };
                    to.push(*at(&self.tails.funcs, callee.0)?);
                    let known = site.args.iter().map(|a| a.known.as_slice());
                    self.pass(id, callee, known)?;
                }
                Callee::Indirect(known) => {
                    let arity = number(site.args.len());
                    for atom in callee_atoms(known) {
                        to.extend(self.tails.node(self.program, id, atom, arity)?);
                        self.partial(id, atom)?;
                    }
                }
                // The kernel's own call of an argument is no tail call.
                Callee::Js { calls, .. } => {
                    for &(arg, arity) in calls {
                        for atom in &at(&site.args, arg)?.known {
                            to.extend(self.tails.node(self.program, id, atom, arity)?);
                            self.partial(id, atom)?;
                        }
                    }
                }
            }
            let kind = match &site.callee {
                Callee::Direct(_) | Callee::Indirect(_) if site.tail => {
                    Kind::Tail(first_site.saturating_add(n))
                }
                Callee::Direct(_) | Callee::Indirect(_) | Callee::Js { .. } => Kind::Call,
            };
            self.list
                .extend(to.into_iter().map(|to| Edge { from, to, kind }));
        }
        for atom in escaped(self.program, id)?.iter() {
            self.escape(id, atom)?;
        }
        for atom in held(self.program, id)?.iter() {
            if let Some(node) = self.tails.node(self.program, id, atom, 0)? {
                self.flow(first, node);
            }
            self.partial(id, atom)?;
        }
        Ok(())
    }

    /// The flows of a call of `item` with the arguments `known` in `id`.
    fn pass<'r>(
        &mut self,
        id: ItemId,
        item: ItemId,
        known: impl Iterator<Item = &'r [Atom]>,
    ) -> Result<(), Ice> {
        let facts = self.analysis.facts(item)?;
        let params = *at(&self.tails.params, item.0)?;
        for (n, known) in (0..number(facts.calls.len())).zip(known) {
            let called = facts.called(n);
            for atom in known {
                if !called.is_empty() {
                    let to = params.saturating_add(n);
                    if *atom == Atom::Data {
                        for arity in called.iter() {
                            self.flow(to, self.tails.data_node(arity));
                        }
                    } else if let Some(node) = self.tails.node(self.program, id, atom, 0)? {
                        self.flow(to, node);
                    }
                }
                if facts.escapes.has(n) {
                    self.escape(id, atom)?;
                }
                self.partial(id, atom)?;
            }
        }
        Ok(())
    }

    /// The flows into the parameters that `atom` gives.
    fn partial(&mut self, id: ItemId, atom: &Atom) -> Result<(), Ice> {
        if let Atom::Partial(symbol, given) = atom
            && let Some(item) = self.program.item(id, *symbol)?
        {
            self.pass(id, item, given.iter().map(Vec::as_slice))?;
            // The other parameters take data.
            let facts = self.analysis.facts(item)?;
            let params = *at(&self.tails.params, item.0)?;
            for n in number(given.len())..number(facts.calls.len()) {
                for arity in facts.called(n).iter() {
                    self.flow(params.saturating_add(n), self.tails.data_node(arity));
                }
            }
        }
        Ok(())
    }

    /// The flows of `atom` into data.
    fn escape(&mut self, id: ItemId, atom: &Atom) -> Result<(), Ice> {
        let Some(node) = self.tails.node(self.program, id, atom, 0)? else {
            return Ok(());
        };
        let arity = match atom {
            // The callers' arguments escape where they are passed.
            Atom::Param(_) | Atom::Data => return Ok(()),
            Atom::Func(n) => at(&self.program.body(id)?.funcs, *n)?.arity,
            Atom::Partial(symbol, given) => match self.program.item(id, *symbol)? {
                Some(item) => first_arity(self.program, item)?.saturating_sub(number(given.len())),
                None => return Ok(()),
            },
            Atom::Item(symbol) => match self.program.item(id, *symbol)? {
                Some(item) if self.program.entry(item)?.item.kind == ItemKind::Function => {
                    first_arity(self.program, item)?
                }
                Some(_) => {
                    // A dictionary or a static function value: any call of
                    // data may reach what it holds.
                    for arity in 0..Arities::COUNT {
                        self.flow(self.tails.data_node(arity), node);
                    }
                    return Ok(());
                }
                None => return Ok(()),
            },
        };
        self.flow(self.tails.data_node(arity), node);
        self.partial(id, atom)
    }
}

/// Edges by the node they leave.
struct Graph {
    /// Where the edges of each node start in `to`, and where the last end.
    starts: Vec<u32>,
    to: Vec<Node>,
}

impl Graph {
    fn new(nodes: u32, edges: &[Edge], take: impl Fn(&Edge) -> bool) -> Self {
        let mut pairs: Vec<(Node, Node)> = edges
            .iter()
            .filter(|e| take(e))
            .map(|e| (e.from, e.to))
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        let mut starts = Vec::with_capacity(usize::try_from(nodes).unwrap_or(0));
        let mut next = pairs.iter().peekable();
        let mut n: u32 = 0;
        for node in 0..nodes {
            starts.push(n);
            while next.next_if(|(from, _)| *from == node).is_some() {
                n = n.saturating_add(1);
            }
        }
        starts.push(n);
        Self {
            starts,
            to: pairs.into_iter().map(|(_, to)| to).collect(),
        }
    }

    fn nodes(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }

    fn range(&self, node: Node) -> Result<(u32, u32), Ice> {
        Ok((
            *at(&self.starts, node)?,
            *at(&self.starts, node.saturating_add(1))?,
        ))
    }
}

/// The strongly connected component of each node, with the nodes in the order
/// in which a search that starts at `roots` in turn leaves them. Components
/// are numbered so that no edge leads to a higher number (Tarjan).
fn components(graph: &Graph, roots: &[Node]) -> Result<(Vec<u32>, Vec<Node>), Ice> {
    const NONE: u32 = u32::MAX;
    let len = graph.nodes();
    let mut part = vec![NONE; len];
    let mut finished = Vec::with_capacity(len);
    let mut index = vec![NONE; len];
    let mut low = vec![NONE; len];
    let (mut next, mut parts) = (0_u32, 0_u32);
    let mut open: Vec<Node> = Vec::new();
    // The path of the search: each node with the next of its edges.
    let mut path: Vec<(Node, u32)> = Vec::new();
    for &root in roots {
        if *at(&index, root)? != NONE {
            continue;
        }
        let mut enter = Some(root);
        loop {
            if let Some(node) = enter.take() {
                *at_mut(&mut index, node)? = next;
                *at_mut(&mut low, node)? = next;
                next = next.saturating_add(1);
                open.push(node);
                path.push((node, graph.range(node)?.0));
            }
            let Some((node, edge)) = path.last_mut() else {
                break;
            };
            let node = *node;
            if *edge < graph.range(node)?.1 {
                let to = *at(&graph.to, *edge)?;
                *edge = edge.saturating_add(1);
                if *at(&index, to)? == NONE {
                    enter = Some(to);
                } else if *at(&part, to)? == NONE {
                    let reached = *at(&index, to)?;
                    let low = at_mut(&mut low, node)?;
                    *low = reached.min(*low);
                }
                continue;
            }
            path.pop();
            finished.push(node);
            let lowest = *at(&low, node)?;
            if let Some(&(parent, _)) = path.last() {
                let low = at_mut(&mut low, parent)?;
                *low = lowest.min(*low);
            }
            if lowest == *at(&index, node)? {
                while let Some(member) = open.pop() {
                    *at_mut(&mut part, member)? = parts;
                    if member == node {
                        break;
                    }
                }
                parts = parts.saturating_add(1);
            }
        }
    }
    Ok((part, finished))
}

/// The nodes that may return the marker: a function with a call that bounces,
/// and everything that stands for such a function or passes its result on.
fn marks(nodes: u32, edges: &[Edge], bounces: &[bool]) -> Result<Vec<bool>, Ice> {
    let mut marks = vec![false; usize::try_from(nodes).unwrap_or(0)];
    let mut work = Vec::new();
    let mut back = Vec::with_capacity(edges.len());
    for edge in edges {
        if edge.kind == Kind::Call {
            continue;
        }
        if let Kind::Tail(site) = edge.kind
            && *at(bounces, site)?
        {
            let mark = at_mut(&mut marks, edge.from)?;
            if !*mark {
                *mark = true;
                work.push(edge.from);
            }
        }
        back.push(Edge {
            from: edge.to,
            to: edge.from,
            kind: edge.kind,
        });
    }
    let back = Graph::new(nodes, &back, |_| true);
    while let Some(node) = work.pop() {
        let (start, end) = back.range(node)?;
        for edge in start..end {
            let to = *at(&back.to, edge)?;
            let mark = at_mut(&mut marks, to)?;
            if !*mark {
                *mark = true;
                work.push(to);
            }
        }
    }
    Ok(marks)
}
