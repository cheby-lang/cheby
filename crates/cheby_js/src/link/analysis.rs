//! Which functions wait, and in which variants they are needed (D-2281,
//! ADR-0096, js-backend.md §5).
//!
//! # What is computed
//!
//! Every function of the program, those written inside an item included, gets
//! an [`Effect`]: whether it may wait whatever it is given, and which
//! parameters of its item make it wait when their values may wait.
//!
//! An item has up to two renderings:
//!
//! - the **closed** one, for calls whose arguments are all known not to wait.
//!   A call of a parameter is a plain call there;
//! - the **open** one, for every other call. A call of a parameter asks the
//!   function value at run time whether it is a generator.
//!
//! The analysis finds the items that some call needs open. An item that waits
//! on its own account is a generator in both renderings, so it gets only one,
//! and that is open when any call needs it so: an open rendering is right for
//! every argument, and only a little slower.
//!
//! # Why it is right
//!
//! The rules only ever add to a set, and they run until nothing changes, so
//! the result is the least one that satisfies them all. It errs on one side:
//!
//! - A function value is followed through parameters, dictionaries and
//!   partial calls. Anywhere else it goes it *escapes*, and a call of a value
//!   out of data may reach every function that escaped and takes that number of
//!   arguments, which [`Analysis::data`] says. So a plain call never meets a
//!   generator.
//! - What an argument of a function value is, nobody knows, so a function that
//!   is used as a value takes data in every parameter. Its arguments escape at
//!   the call, which the record lists.
//! - A function written in an item that waits only through a parameter is a
//!   generator in the open rendering alone. The item is open exactly when some
//!   call passes a value there that may wait, so the closed rendering never
//!   holds such a function while the parameter waits.
//! - A kernel calls the arguments in [`Callee::Js::calls`] itself, so it waits
//!   when they do, and then its variant `…$s` is called, a generator.

use std::borrow::Cow;

use cheby_iface::Ice;

use super::graph::{ItemId, Program, at, at_mut, number};
use crate::record::{Atom, Body, Callee, ItemKind, Op, SymbolId};

/// A set of an item's parameters. Those from the 63rd on share one bit, which
/// is right because the set only says where something may be.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(super) struct Params(u64);

impl Params {
    const LAST: u32 = 63;

    fn one(n: u32) -> Self {
        Self(1_u64.checked_shl(n.min(Self::LAST)).unwrap_or(0))
    }

    pub(super) fn has(self, n: u32) -> bool {
        self.0 & Self::one(n).0 != 0
    }

    pub(super) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    const fn add(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// A set of numbers of arguments. Those from 31 on share one bit.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(super) struct Arities(u32);

impl Arities {
    const LAST: u32 = 31;

    pub(super) fn one(n: u32) -> Self {
        Self(1_u32.checked_shl(n.min(Self::LAST)).unwrap_or(0))
    }

    pub(super) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    const fn meets(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    const fn add(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// The numbers in the set.
    pub(super) fn iter(self) -> impl Iterator<Item = u32> {
        (0..=Self::LAST).filter(move |&n| self.meets(Self::one(n)))
    }

    /// How many numbers a set can tell apart.
    pub(super) const COUNT: u32 = 32;
}

/// When calling a function, or using a value, may wait.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(super) struct Effect {
    /// Whatever the item is given.
    pub(super) own: bool,
    /// When one of these parameters of the item may wait.
    pub(super) params: Params,
}

impl Effect {
    const fn add(&mut self, other: Self) {
        self.own |= other.own;
        self.params.add(other.params);
    }

    /// Whether it may wait in a rendering that is `open`.
    pub(super) const fn waits(self, open: bool) -> bool {
        self.own || (open && !self.params.is_empty())
    }
}

/// What is known of an item.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub(super) struct Facts {
    /// One per function of the body. The first is the item's own, or what a
    /// value holds.
    pub(super) funcs: Vec<Effect>,
    /// The parameters on which any of the item's code depends.
    pub(super) decides: Params,
    /// How each parameter is called, also by the functions it is passed on to.
    pub(super) calls: Vec<Arities>,
    /// The parameters that go into data.
    pub(super) escapes: Params,
    /// For a value: the numbers of arguments of the functions in it that may
    /// wait.
    held: Arities,
    /// Whether some call needs the open rendering.
    pub(super) open: bool,
    /// Whether the item is used as a function value.
    pub(super) as_value: bool,
}

impl Facts {
    /// The effect of the item itself.
    pub(super) fn effect(&self) -> Effect {
        self.funcs.first().copied().unwrap_or_default()
    }

    /// How the parameter `n` is called.
    pub(super) fn called(&self, n: u32) -> Arities {
        usize::try_from(n)
            .ok()
            .and_then(|n| self.calls.get(n))
            .copied()
            .unwrap_or_default()
    }
}

/// How a call is made.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Choice {
    /// Whether the open rendering of the callee is called.
    pub(super) open: bool,
    /// Whether the call may wait.
    pub(super) waits: bool,
}

/// The result, over the items that the program reaches.
#[derive(Debug)]
pub(super) struct Analysis {
    /// By [`ItemId`]; empty facts for an item that is not reached.
    facts: Vec<Facts>,
    /// The numbers of arguments with which a function that may wait is in
    /// data.
    data: Arities,
}

impl Analysis {
    /// Analyses the items `reached`. The runtime calls `roots` as values.
    pub(super) fn new(
        program: &Program<'_>,
        reached: &[ItemId],
        roots: &[ItemId],
    ) -> Result<Self, Ice> {
        let mut facts = vec![Facts::default(); program.items.len()];
        let mut users: Vec<Vec<ItemId>> = vec![Vec::new(); program.items.len()];
        for &id in reached {
            let entry = program.entry(id)?;
            let body = program.body(id)?;
            *at_mut(&mut facts, id.0)? = Facts {
                funcs: vec![Effect::default(); body.funcs.len().max(1)],
                calls: vec![Arities::default(); entry.item.params.len()],
                ..Facts::default()
            };
            for named in named_items(program, id, body)? {
                at_mut(&mut users, named.0)?.push(id);
            }
        }
        for root in roots {
            at_mut(&mut facts, root.0)?.as_value = true;
        }
        for &id in reached {
            for op in &program.body(id)?.ops {
                if let Op::FnValue(symbol) = op
                    && let Some(item) = program.item(id, *symbol)?
                {
                    at_mut(&mut facts, item.0)?.as_value = true;
                }
            }
        }
        let mut this = Self {
            facts,
            data: Arities::default(),
        };
        // The last items come first out of the list. A module's callees are
        // mostly in the records before its own, so start with those.
        let mut work: Vec<ItemId> = reached.iter().rev().copied().collect();
        let mut queued = vec![false; program.items.len()];
        for id in reached {
            *at_mut(&mut queued, id.0)? = true;
        }
        while let Some(id) = work.pop() {
            *at_mut(&mut queued, id.0)? = false;
            let data = this.data;
            let mut opened = Vec::new();
            let before = at(&this.facts, id.0)?.clone();
            let after = this.item(program, id, before.clone(), &mut opened)?;
            let mut again: Vec<ItemId> = Vec::new();
            if after != before {
                again.extend_from_slice(at(&users, id.0)?);
                again.push(id);
                *at_mut(&mut this.facts, id.0)? = after;
            }
            for item in opened {
                let facts = at_mut(&mut this.facts, item.0)?;
                if !facts.open {
                    facts.open = true;
                    again.push(item);
                }
            }
            if this.data != data {
                // At most one round per number of arguments.
                again.extend_from_slice(reached);
            }
            for item in again {
                let queued = at_mut(&mut queued, item.0)?;
                if !*queued {
                    *queued = true;
                    work.push(item);
                }
            }
        }
        Ok(this)
    }

    /// The facts of the item `id`.
    pub(super) fn facts(&self, id: ItemId) -> Result<&Facts, Ice> {
        at(&self.facts, id.0)
    }

    /// The facts of `id` by one more look at its code. Items that a call
    /// needs open go to `opened`.
    fn item(
        &mut self,
        program: &Program<'_>,
        id: ItemId,
        mut facts: Facts,
        opened: &mut Vec<ItemId>,
    ) -> Result<Facts, Ice> {
        let body = program.body(id)?;
        for site in &body.sites {
            let mut effect = Effect::default();
            match &site.callee {
                Callee::Direct(symbol) => {
                    let Some(item) = program.item(id, *symbol)? else {
                        continue;
                    };
                    // A call of itself reads what is known so far.
                    let own;
                    let target = if item == id {
                        own = facts.clone();
                        &own
                    } else {
                        at(&self.facts, item.0)?
                    };
                    let whole = target.effect();
                    effect.own |= whole.own;
                    let mut data = Arities::default();
                    for (n, arg) in (0_u32..).zip(&site.args) {
                        let called = target.called(n);
                        for atom in &arg.known {
                            if target.decides.has(n) {
                                let e = self.atom(program, id, &facts, atom, called)?;
                                facts.decides.add(e.params);
                                if !whole.params.is_empty() {
                                    effect.add(e);
                                }
                                if e.waits(facts.open) {
                                    opened.push(item);
                                }
                            }
                            self.note_calls(program, id, &mut facts, atom, called)?;
                            if target.escapes.has(n) {
                                data.add(self.escape(program, id, &mut facts, atom)?);
                            }
                        }
                    }
                    self.data.add(data);
                }
                Callee::Indirect(known) => {
                    let called = Arities::one(number(site.args.len()));
                    for atom in callee_atoms(known) {
                        effect.add(self.atom(program, id, &facts, atom, called)?);
                        self.note_calls(program, id, &mut facts, atom, called)?;
                    }
                }
                Callee::Js { waits, calls, .. } => {
                    effect.own |= waits;
                    for &(arg, arity) in calls {
                        let called = Arities::one(arity);
                        for atom in &at(&site.args, arg)?.known {
                            effect.add(self.atom(program, id, &facts, atom, called)?);
                            self.note_calls(program, id, &mut facts, atom, called)?;
                        }
                    }
                }
            }
            facts.decides.add(effect.params);
            at_mut(&mut facts.funcs, site.func)?.add(effect);
        }
        let mut data = Arities::default();
        for atom in escaped(program, id)?.iter() {
            data.add(self.escape(program, id, &mut facts, atom)?);
        }
        self.data.add(data);
        for atom in held(program, id)?.iter() {
            let held = self.escape(program, id, &mut facts, atom)?;
            facts.held.add(held);
        }
        if !facts.held.is_empty() {
            at_mut(&mut facts.funcs, 0)?.own = true;
        }
        for op in &body.ops {
            if let Op::FnValue(symbol) = op
                && let Some(item) = program.item(id, *symbol)?
                && self.value(item)?.open
            {
                opened.push(item);
            }
        }
        Ok(facts)
    }

    /// The effect of a call of `atom`, or of the calls that a function makes
    /// when it is given `atom`, with the numbers `called` of arguments. The
    /// code of `id` mentions the atom.
    fn atom(
        &self,
        program: &Program<'_>,
        id: ItemId,
        facts: &Facts,
        atom: &Atom,
        called: Arities,
    ) -> Result<Effect, Ice> {
        Ok(match atom {
            Atom::Param(n) => Effect {
                own: false,
                params: Params::one(*n),
            },
            Atom::Func(n) => *at(&facts.funcs, *n)?,
            Atom::Item(symbol) => match program.item(id, *symbol)? {
                Some(item) => Effect {
                    own: self.value(item)?.waits,
                    params: Params::default(),
                },
                None => Effect::default(),
            },
            Atom::Partial(symbol, given) => {
                let Some(item) = program.item(id, *symbol)? else {
                    return Ok(Effect::default());
                };
                let target = self.facts(item)?;
                let whole = target.effect();
                let mut effect = Effect {
                    own: whole.own,
                    params: Params::default(),
                };
                for n in 0..number(target.calls.len()) {
                    if !whole.params.has(n) {
                        continue;
                    }
                    let called = target.called(n);
                    match usize::try_from(n).ok().and_then(|n| given.get(n)) {
                        Some(known) => {
                            for atom in known {
                                effect.add(self.atom(program, id, facts, atom, called)?);
                            }
                        }
                        None => effect.own |= self.data.meets(called),
                    }
                }
                effect
            }
            Atom::Data => Effect {
                own: self.data.meets(called),
                params: Params::default(),
            },
        })
    }

    /// How a function value of the item `id` behaves. Its arguments come out
    /// of data.
    pub(super) fn value(&self, id: ItemId) -> Result<Choice, Ice> {
        let facts = self.facts(id)?;
        let open = (0_u32..)
            .zip(&facts.calls)
            .any(|(n, &called)| facts.decides.has(n) && self.data.meets(called));
        let effect = facts.effect();
        Ok(Choice {
            open,
            waits: effect.waits(open),
        })
    }

    /// How a call with the arguments `known` is made in the rendering of `id`
    /// that is `open`.
    pub(super) fn call<'r>(
        &self,
        program: &Program<'_>,
        (id, open): (ItemId, bool),
        callee: ItemId,
        known: impl Iterator<Item = &'r [Atom]>,
    ) -> Result<Choice, Ice> {
        let facts = self.facts(id)?;
        let target = self.facts(callee)?;
        let mut needs_open = false;
        for (n, known) in (0_u32..).zip(known) {
            if target.decides.has(n) {
                for atom in known {
                    let e = self.atom(program, id, facts, atom, target.called(n))?;
                    needs_open |= e.waits(open);
                }
            }
        }
        Ok(Choice {
            open: needs_open,
            waits: target.effect().waits(needs_open),
        })
    }

    /// Whether a call of one of `known` with `arity` arguments may wait in
    /// the rendering of `id` that is `open`.
    pub(super) fn may_wait(
        &self,
        program: &Program<'_>,
        (id, open): (ItemId, bool),
        known: &[Atom],
        arity: u32,
    ) -> Result<bool, Ice> {
        let facts = self.facts(id)?;
        for atom in callee_atoms(known) {
            if self
                .atom(program, id, facts, atom, Arities::one(arity))?
                .waits(open)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Notes that the parameters in `atom` are called as `called` says.
    fn note_calls(
        &self,
        program: &Program<'_>,
        id: ItemId,
        facts: &mut Facts,
        atom: &Atom,
        called: Arities,
    ) -> Result<(), Ice> {
        match atom {
            Atom::Param(n) => {
                if let Some(calls) = usize::try_from(*n)
                    .ok()
                    .and_then(|n| facts.calls.get_mut(n))
                {
                    calls.add(called);
                }
            }
            Atom::Partial(symbol, given) => {
                if let Some(item) = program.item(id, *symbol)? {
                    for (n, known) in (0_u32..).zip(given) {
                        let called = if item == id {
                            facts.called(n)
                        } else {
                            self.facts(item)?.called(n)
                        };
                        for atom in known {
                            self.note_calls(program, id, facts, atom, called)?;
                        }
                    }
                }
            }
            Atom::Func(_) | Atom::Item(_) | Atom::Data => {}
        }
        Ok(())
    }

    /// Notes that `atom` goes into data, or is held by a value, and returns
    /// the numbers of arguments with which it may wait there.
    fn escape(
        &self,
        program: &Program<'_>,
        id: ItemId,
        facts: &mut Facts,
        atom: &Atom,
    ) -> Result<Arities, Ice> {
        let mut out = Arities::default();
        match atom {
            Atom::Param(n) => facts.escapes.add(Params::one(*n)),
            Atom::Func(n) => {
                if at(&facts.funcs, *n)?.waits(facts.open) {
                    out.add(Arities::one(at(&program.body(id)?.funcs, *n)?.arity));
                }
            }
            Atom::Item(symbol) => {
                if let Some(item) = program.item(id, *symbol)? {
                    if program.entry(item)?.item.kind != ItemKind::Function {
                        out.add(self.facts(item)?.held);
                    } else if self.value(item)?.waits {
                        out.add(Arities::one(first_arity(program, item)?));
                    }
                }
            }
            Atom::Partial(symbol, given) => {
                let Some(item) = program.item(id, *symbol)? else {
                    return Ok(out);
                };
                if self
                    .atom(program, id, facts, atom, Arities::default())?
                    .waits(facts.open)
                {
                    let arity = first_arity(program, item)?;
                    out.add(Arities::one(arity.saturating_sub(number(given.len()))));
                }
                for (n, known) in (0_u32..).zip(given) {
                    let escapes = if item == id {
                        facts.escapes
                    } else {
                        self.facts(item)?.escapes
                    };
                    if escapes.has(n) {
                        for atom in known {
                            out.add(self.escape(program, id, facts, atom)?);
                        }
                    }
                }
            }
            Atom::Data => {}
        }
        Ok(out)
    }
}

/// The number of parameters of the function `item`.
pub(super) fn first_arity(program: &Program<'_>, item: ItemId) -> Result<u32, Ice> {
    Ok(program.body(item)?.funcs.first().map_or(0, |f| f.arity))
}

/// The functions that the code of `id` puts into data.
pub(super) fn escaped<'a>(program: &Program<'a>, id: ItemId) -> Result<Cow<'a, [Atom]>, Ice> {
    let body = program.body(id)?;
    if body.escapes.is_empty() {
        implied(program, id)
    } else {
        Ok(Cow::Borrowed(&body.escapes))
    }
}

/// The functions that the value `id` is or holds.
pub(super) fn held<'a>(program: &Program<'a>, id: ItemId) -> Result<Cow<'a, [Atom]>, Ice> {
    let body = program.body(id)?;
    if body.holds.is_empty() {
        implied(program, id)
    } else {
        Ok(Cow::Borrowed(&body.holds))
    }
}

/// What a value holds whose record does not say it, such as a constant: all
/// that its code mentions. It may be a list or another part of the program's
/// data, so its functions are in data too.
fn implied<'a>(program: &Program<'a>, id: ItemId) -> Result<Cow<'a, [Atom]>, Ice> {
    let body = program.body(id)?;
    if program.entry(id)?.item.kind == ItemKind::Function || !body.holds.is_empty() {
        return Ok(Cow::Borrowed(&[]));
    }
    Ok(body
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::Sym(symbol) | Op::FnValue(symbol) => Some(Atom::Item(*symbol)),
            Op::Text { .. } | Op::Site(_) | Op::Func(_) | Op::At { .. } => None,
        })
        .collect())
}

/// What an indirect call may reach. A callee of which the record says nothing
/// is out of data.
pub(super) fn callee_atoms(known: &[Atom]) -> &[Atom] {
    if known.is_empty() {
        &[Atom::Data]
    } else {
        known
    }
}

/// The items whose facts the facts of `id` are made of.
fn named_items(program: &Program<'_>, id: ItemId, body: &Body) -> Result<Vec<ItemId>, Ice> {
    fn atoms(list: &[Atom], out: &mut Vec<SymbolId>) {
        for atom in list {
            match atom {
                Atom::Item(symbol) => out.push(*symbol),
                Atom::Partial(symbol, given) => {
                    out.push(*symbol);
                    for known in given {
                        atoms(known, out);
                    }
                }
                Atom::Param(_) | Atom::Func(_) | Atom::Data => {}
            }
        }
    }
    let mut symbols = Vec::new();
    for op in &body.ops {
        match op {
            Op::FnValue(symbol) => symbols.push(*symbol),
            // See [`implied`].
            Op::Sym(symbol) if program.entry(id)?.item.kind != ItemKind::Function => {
                symbols.push(*symbol);
            }
            Op::Sym(_) | Op::Text { .. } | Op::Site(_) | Op::Func(_) | Op::At { .. } => {}
        }
    }
    for site in &body.sites {
        match &site.callee {
            Callee::Direct(symbol) => symbols.push(*symbol),
            Callee::Indirect(known) => atoms(known, &mut symbols),
            Callee::Js { .. } => {}
        }
        for arg in &site.args {
            atoms(&arg.known, &mut symbols);
        }
    }
    atoms(&body.escapes, &mut symbols);
    atoms(&body.holds, &mut symbols);
    symbols.sort_unstable();
    symbols.dedup();
    let mut out = Vec::with_capacity(symbols.len());
    for symbol in symbols {
        if let Some(item) = program.item(id, symbol)? {
            out.push(item);
        }
    }
    Ok(out)
}
