//! The check that no contract reaches foreign code (§11.9, D-2534,
//! D-2557, D-2780 to D-2783), and the fact in each function's signature
//! that makes it read only interfaces (D-246).
//!
//! Once a module's bodies are checked, [`finish_interface`] walks every body
//! for the places that can reach a foreign function: a call of a function
//! (whose own fact or `@external` decides), a call through a dictionary, a
//! call through a function value or a `dyn` value (D-2557). It finds each
//! function's [`Reach`] as a fixed point over the module's call graph, which
//! recursion inside the module needs, takes the facts of other modules'
//! functions from their interfaces, and records the facts in the
//! module's interface before dependents read it.
//!
//! The fact is parametric (D-2780). A function's calls through the
//! dictionaries of its bounds, and its calls of the function values that
//! its parameters hold, are recorded by position, and every call that
//! supplies them decides what they reach: a dictionary by the functions
//! of its type, a value by what the argument is. A closure written in the
//! body, a local function and a function named by its path are known;
//! any other function value can reach any function.
//!
//! A clause, an invariant or the condition of a refined alias that can
//! reach a foreign function is E0089 at the place in it that does. A
//! clause may call through its function's bounds, and a call that gives
//! such a function a dictionary that can reach one is E0089 at the call
//! (D-2781).

use std::collections::BTreeSet;

use cheby_diag::TextSize;
use cheby_diag::{Diagnostic, Span, codes};
use cheby_iface::{
    DefId, DefIndex, DefKind, Foreign, ForeignTarget, Generics, Ice, IndexVec, ItemSig,
    ModuleInterface, PackageId, Reach, TyKind, const_safe_module, interface_fns, interface_hash,
};
use cheby_resolve::LocalId;

use crate::TypesInput;
use crate::thir::{self, Body, Callee, CheckOf, Dict, ExprId, ExprKind, InterpPart, OpImpl};

/// Finds what each function of the module can reach of foreign code from
/// its checked bodies `thir`, reports E0089 at each contract that can
/// reach a foreign function, records the facts in `own` and computes its
/// hash again (D-2534, D-2780). Run it after the module's bodies are
/// checked and before dependents read `own`.
///
/// # Errors
///
/// An [`Ice`] if THIR and the interface disagree.
pub fn finish_interface(
    input: &TypesInput<'_>,
    own: &mut ModuleInterface,
    thir: &thir::Module,
) -> Result<Vec<Diagnostic>, Ice> {
    let (facts, diags) = {
        let mut cx = Cx::new(input, own, thir)?;
        cx.solve()?;
        let diags = cx.diagnostics()?;
        (cx.facts(), diags)
    };
    let mut changed = false;
    for (index, reach) in facts {
        let had = match own.item(index).map(|item| &item.sig) {
            Some(ItemSig::Fn(sig)) => sig.reach.as_deref().cloned().unwrap_or_default(),
            _ => continue,
        };
        if had != reach {
            own.set_reach(index, reach)?;
            changed = true;
        }
    }
    if changed {
        own.hash = Some(interface_hash(
            own,
            &input.deps,
            input.modules,
            input.globals,
        )?);
    }
    Ok(diags)
}

/// Where an expression stands: in a body, or in a clause of a contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Region {
    Body,
    Clause(Clause),
}

/// The kind of contract a clause belongs to, for E0089's message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clause {
    Requires,
    Ensures,
    Invariant,
    Refinement,
}

impl Clause {
    const fn text(self) -> &'static str {
        match self {
            Self::Requires => "`requires` clause",
            Self::Ensures => "`ensures` clause",
            Self::Invariant => "invariant",
            Self::Refinement => "condition of a refined alias",
        }
    }
}

/// What an argument at a parameter that the callee calls is (D-2780).
#[derive(Clone, Copy, Debug)]
enum Arg {
    /// A closure written there, a local function or a function named by
    /// its path: what it reaches is in the body already.
    Known,
    /// The value of the caller's parameter at this index.
    Param(u32),
    /// Any other function value.
    Unknown(Span),
}

/// A place in a body that can reach something.
#[derive(Clone, Debug)]
enum Event {
    /// A call of the function `def`, or its mention as a value or as a
    /// dictionary's function, with the dictionaries and the arguments it is
    /// given.
    Use {
        def: DefId,
        dicts: Box<[Dict]>,
        args: Box<[Arg]>,
    },
    /// A call of the interface function `iface_fn` through `dict`.
    Through { iface_fn: DefId, dict: Dict },
    /// A call through a function value or a `dyn` value (D-2557), or the
    /// function's own foreign code.
    Direct(ForeignTarget),
    /// A call of the function value that the parameter at this index holds.
    Param(u32),
}

/// An event with where it is.
#[derive(Clone, Debug)]
struct Site {
    event: Event,
    span: Span,
    region: Region,
}

/// A foreign function, or a call that can reach any function, found from
/// a site: the functions on the way, from what the site calls.
#[derive(Clone, Debug)]
struct Found {
    target: ForeignTarget,
    /// The functions on the way, as this module's messages name them.
    chain: Vec<Box<str>>,
    /// The first of them by its full path, for the fact (D-2780).
    via: Option<Box<str>>,
    /// The site passes a function value that the first function on the
    /// way calls, at this span.
    passed: Option<Span>,
}

impl Found {
    fn behind(mut self, shown: &str, path: &str) -> Self {
        self.chain.insert(0, shown.into());
        self.via = Some(path.into());
        self
    }
}

/// What a site gives the function that holds it.
#[derive(Clone, Debug, Default)]
struct Outcome {
    /// What it reaches whatever the function is given.
    foreign: Option<Found>,
    /// What a contract checked on the way reaches (D-2781).
    check_foreign: Option<Found>,
    /// The function's own bounds it calls through.
    bounds: BTreeSet<u32>,
    /// The function's own parameters whose values it calls.
    calls: BTreeSet<u32>,
    /// The function's own bounds that a checked contract calls through.
    checks: BTreeSet<u32>,
}

impl Outcome {
    fn merge(&mut self, other: Self) {
        if self.foreign.is_none() {
            self.foreign = other.foreign;
        }
        if self.check_foreign.is_none() {
            self.check_foreign = other.check_foreign;
        }
        self.bounds.extend(other.bounds);
        self.calls.extend(other.calls);
        self.checks.extend(other.checks);
    }
}

/// A body of the module and what it found.
struct Unit {
    /// The function whose fact it gives, `None` for a contract's check.
    index: Option<DefIndex>,
    /// The flat place of each bound of its type parameters (D-2780).
    generics: Generics,
    /// The fact it starts from: its own foreign code.
    seed: Reach,
    sites: Vec<Site>,
    /// Whether only its clauses count: the check of a function's
    /// `requires` clauses holds a copy of the function's body.
    clauses_only: bool,
}

/// A summary during the fixed point.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Summary {
    foreign: Option<Foreign>,
    bounds: BTreeSet<u32>,
    calls: BTreeSet<u32>,
    checks: BTreeSet<u32>,
}

impl Summary {
    fn of(reach: &Reach) -> Self {
        Self {
            foreign: reach.foreign.clone(),
            bounds: reach.bounds.iter().copied().collect(),
            calls: reach.calls.iter().copied().collect(),
            checks: reach.checks.iter().copied().collect(),
        }
    }

    fn reach(&self) -> Reach {
        Reach {
            foreign: self.foreign.clone(),
            bounds: self.bounds.iter().copied().collect(),
            calls: self.calls.iter().copied().collect(),
            checks: self.checks.iter().copied().collect(),
        }
    }
}

struct Cx<'a> {
    input: &'a TypesInput<'a>,
    own: &'a ModuleInterface,
    units: Vec<Unit>,
    /// The summary of each of the module's functions, by `DefIndex`.
    local: IndexVec<DefIndex, Option<Summary>>,
}

impl<'a> Cx<'a> {
    fn new(
        input: &'a TypesInput<'a>,
        own: &'a ModuleInterface,
        thir: &thir::Module,
    ) -> Result<Self, Ice> {
        let mut local = IndexVec::new();
        for _ in &own.items {
            local.push(None)?;
        }
        let mut cx = Self {
            input,
            own,
            units: Vec::new(),
            local,
        };
        for f in &thir.fns {
            let unit = cx.unit(f)?;
            if let Some(index) = unit.index {
                *cx.local
                    .get_mut(index)
                    .ok_or_else(|| Ice::new("a function outside its interface"))? =
                    Some(Summary::of(&unit.seed));
            }
            cx.units.push(unit);
        }
        Ok(cx)
    }

    /// The body of `f` and its sites.
    fn unit(&self, f: &thir::FnDef) -> Result<Unit, Ice> {
        let item = self
            .own
            .item(f.def.index)
            .ok_or_else(|| Ice::new("a checked function outside its interface"))?;
        let ItemSig::Fn(sig) = &item.sig else {
            return Err(Ice::new("a checked function without a function signature"));
        };
        let index = (item.kind == DefKind::Fn).then_some(f.def.index);
        let seed = if index.is_some() && (f.native_external.is_some() || f.js_external.is_some()) {
            self.external_seed(f.def, sig)?
        } else {
            Reach::default()
        };
        let clause = match &f.check_of {
            None | Some(CheckOf::Requires(_) | CheckOf::Checked(_) | CheckOf::Interface { .. }) => {
                None
            }
            Some(CheckOf::Invariant(_)) => Some(Clause::Invariant),
            Some(CheckOf::Refinement(_)) => Some(Clause::Refinement),
        };
        let mut sites = match &f.body {
            Some(body) => Walk::new(body, clause).run()?,
            None => Vec::new(),
        };
        // An external's `ensures` clauses and refined return type are
        // checked after the foreign call, out of a body of their own
        // (D-2772), so their sites are the function's too.
        if let Some(checks) = f.foreign_checks.as_deref() {
            sites.extend(Walk::new(checks, clause).run()?);
        }
        Ok(Unit {
            index,
            generics: sig.generics.clone(),
            seed,
            sites,
            // An interface function's check holds its clauses around `""`
            // (D-2861).
            clauses_only: matches!(
                f.check_of,
                Some(CheckOf::Requires(_) | CheckOf::Checked(_) | CheckOf::Interface { .. })
            ),
        })
    }

    /// What an `@external` function reaches of its own: itself, unless it
    /// is a kernel that constants may use, which may call every function
    /// value and dictionary it is given (D-2534, D-2780).
    fn external_seed(&self, def: DefId, sig: &cheby_iface::FnSig) -> Result<Reach, Ice> {
        let info = self.input.modules.try_get(def.module)?;
        if info.package == PackageId::STD && const_safe_module(info.path.segments()) {
            let count: usize = sig.generics.params.iter().map(|p| p.bounds.len()).sum();
            let bounds = (0..count)
                .map(|i| u32::try_from(i).map_err(|_| Ice::new("too many bounds")))
                .collect::<Result<_, _>>()?;
            let mut calls = Vec::new();
            for (i, param) in sig.params.iter().enumerate() {
                if matches!(self.input.globals.types.kind(param.ty), TyKind::Fn { .. }) {
                    calls.push(u32::try_from(i).map_err(|_| Ice::new("too many parameters"))?);
                }
            }
            return Ok(Reach {
                foreign: None,
                bounds,
                calls: calls.into(),
                checks: Box::default(),
            });
        }
        Ok(Reach {
            foreign: Some(Foreign {
                target: ForeignTarget::Function(self.path(def)?.into()),
                via: None,
            }),
            ..Reach::default()
        })
    }

    /// The function `def` by its module path and name, as a program
    /// outside its module names it: `app::audit::log`, or `io::println`
    /// for std's, whose `std::` an import leaves out.
    fn path(&self, def: DefId) -> Result<String, Ice> {
        let info = self.input.modules.try_get(def.module)?;
        let item = self.input.item(self.own, def)?;
        let name = self.input.globals.names.get(item.name);
        let module = info.path.to_string();
        let module = match module.strip_prefix("std::") {
            Some(rest) if info.package == PackageId::STD => rest.to_owned(),
            Some(_) | None => module,
        };
        Ok(format!("{module}::{name}"))
    }

    /// A path of [`Self::path`]'s form as this module's messages show it:
    /// a function of the module by its name alone, and a dependency's
    /// package without the version that tells two of its versions apart,
    /// `ledger#0.1`, as a program names it.
    fn local(&self, path: &str) -> Box<str> {
        let own = self
            .input
            .modules
            .get(self.input.module)
            .map(|info| format!("{}::", info.path));
        if let Some(rest) = own
            .and_then(|own| path.strip_prefix(&own).map(str::to_owned))
            .filter(|rest| !rest.contains("::"))
        {
            return rest.into();
        }
        match path.split_once("::") {
            Some((package, rest)) => match package.split_once('#') {
                Some((name, _)) => format!("{name}::{rest}").into(),
                None => path.into(),
            },
            None => path.into(),
        }
    }

    /// `found` with its foreign function as this module's messages show
    /// it.
    fn localized(&self, mut found: Found) -> Found {
        if let ForeignTarget::Function(path) = &found.target {
            found.target = ForeignTarget::Function(self.local(path));
        }
        found
    }

    /// The function `def` as this module's messages name it.
    fn shown(&self, def: DefId) -> Result<String, Ice> {
        Ok(self.local(&self.path(def)?).into())
    }

    /// The summary of the function `def`: the module's own from the fixed
    /// point, another module's from its interface.
    fn summary(&self, def: DefId) -> Result<Summary, Ice> {
        if def.module == self.input.module {
            return Ok(self
                .local
                .get(def.index)
                .and_then(Option::as_ref)
                .cloned()
                .unwrap_or_default());
        }
        Ok(match &self.input.item(self.own, def)?.sig {
            ItemSig::Fn(sig) => sig
                .reach
                .as_deref()
                .map_or_else(Summary::default, Summary::of),
            ItemSig::Type(_)
            | ItemSig::Ctor(_)
            | ItemSig::Alias(_)
            | ItemSig::Const(_)
            | ItemSig::Interface(_)
            | ItemSig::InterfaceFn(_)
            | ItemSig::Test
            | ItemSig::Error => Summary::default(),
        })
    }

    /// The flat place of bound `bound` of type parameter `param` in
    /// `generics`.
    fn flat(generics: &Generics, param: cheby_iface::ParamIdx, bound: u32) -> Result<u32, Ice> {
        let before: usize = generics
            .params
            .iter_enumerated()
            .take_while(|(p, _)| *p != param)
            .map(|(_, g)| g.bounds.len())
            .sum();
        u32::try_from(before)
            .ok()
            .and_then(|b| b.checked_add(bound))
            .ok_or_else(|| Ice::new("too many bounds"))
    }

    /// What a use of `def` with `dicts` and `args` gives.
    fn use_of(
        &self,
        generics: &Generics,
        def: DefId,
        dicts: &[Dict],
        args: &[Arg],
    ) -> Result<Outcome, Ice> {
        let summary = self.summary(def)?;
        let mut out = Outcome::default();
        if summary.foreign.is_none()
            && summary.bounds.is_empty()
            && summary.calls.is_empty()
            && summary.checks.is_empty()
        {
            return Ok(out);
        }
        let path = self.shown(def)?;
        let full = self.path(def)?;
        if let Some(foreign) = &summary.foreign {
            // A foreign function reached by a call of itself.
            let itself = foreign.via.is_none()
                && matches!(&foreign.target, ForeignTarget::Function(p) if **p == *self.path(def)?);
            let chain = if itself {
                Vec::new()
            } else {
                std::iter::once(path.clone().into())
                    .chain(foreign.via.as_deref().map(|via| self.local(via)))
                    .collect()
            };
            out.foreign = Some(Found {
                target: foreign.target.clone(),
                via: (!itself).then(|| full.clone().into()),
                chain,
                passed: None,
            });
        }
        for &i in &summary.bounds {
            let Some(dict) = usize::try_from(i).ok().and_then(|i| dicts.get(i)) else {
                continue;
            };
            let got = self.dict(generics, dict, None)?;
            out.merge(Outcome {
                foreign: got.foreign.map(|f| f.behind(&path, &full)),
                check_foreign: got.check_foreign.map(|f| f.behind(&path, &full)),
                ..got
            });
        }
        for &i in &summary.checks {
            let Some(dict) = usize::try_from(i).ok().and_then(|i| dicts.get(i)) else {
                continue;
            };
            let got = self.dict(generics, dict, None)?;
            if out.check_foreign.is_none() {
                out.check_foreign = got
                    .foreign
                    .or(got.check_foreign)
                    .map(|f| f.behind(&path, &full));
            }
            out.checks.extend(got.bounds);
            out.checks.extend(got.checks);
        }
        for &k in &summary.calls {
            match usize::try_from(k).ok().and_then(|k| args.get(k)) {
                Some(Arg::Known) => {}
                Some(Arg::Param(j)) => {
                    out.calls.insert(*j);
                }
                Some(Arg::Unknown(span)) => {
                    if out.foreign.is_none() {
                        out.foreign = Some(Found {
                            target: ForeignTarget::Value,
                            chain: vec![path.clone().into()],
                            via: Some(full.clone().into()),
                            passed: Some(*span),
                        });
                    }
                }
                // A function mentioned as a value: whoever calls it passes
                // values that are not known here.
                None => {
                    if out.foreign.is_none() {
                        out.foreign = Some(Found {
                            target: ForeignTarget::Value,
                            chain: vec![path.clone().into()],
                            via: Some(full.clone().into()),
                            passed: None,
                        });
                    }
                }
            }
        }
        Ok(out)
    }

    /// What a dictionary gives where it is called through or passed on:
    /// `only` picks the function of one interface function.
    fn dict(&self, generics: &Generics, dict: &Dict, only: Option<DefId>) -> Result<Outcome, Ice> {
        let mut out = Outcome::default();
        match dict {
            Dict::Impl { iface, fns, .. } => {
                let pick = match only {
                    Some(iface_fn) => {
                        let order =
                            interface_fns(*iface, &|def| self.input.item(self.own, def).ok())?;
                        order.iter().position(|&f| f == iface_fn)
                    }
                    None => None,
                };
                for (i, f) in fns.iter().enumerate() {
                    if pick.is_some_and(|p| p != i) {
                        continue;
                    }
                    out.merge(self.use_of(generics, f.def, &f.dicts, &[])?);
                }
            }
            Dict::Param { param, bound } => {
                out.bounds.insert(Self::flat(generics, *param, *bound)?);
            }
            Dict::Embedded { of, .. } => out.merge(self.dict(generics, of, None)?),
            Dict::Tuple { elems, .. } => {
                for elem in elems {
                    out.merge(self.dict(generics, elem, only)?);
                }
            }
            Dict::Dyn { .. } => {
                out.foreign = Some(Found {
                    target: ForeignTarget::Dyn,
                    chain: Vec::new(),
                    via: None,
                    passed: None,
                });
            }
        }
        Ok(out)
    }

    /// What `site` of a body with `generics` gives.
    fn outcome(&self, generics: &Generics, site: &Site) -> Result<Outcome, Ice> {
        Ok(match &site.event {
            Event::Use { def, dicts, args } => self.use_of(generics, *def, dicts, args)?,
            Event::Through { iface_fn, dict } => self.dict(generics, dict, Some(*iface_fn))?,
            Event::Direct(target) => Outcome {
                foreign: Some(Found {
                    target: target.clone(),
                    chain: Vec::new(),
                    via: None,
                    passed: None,
                }),
                ..Outcome::default()
            },
            Event::Param(k) => Outcome {
                calls: BTreeSet::from([*k]),
                ..Outcome::default()
            },
        })
    }

    /// The summary of `unit` under the current summaries.
    fn summarize(&self, unit: &Unit) -> Result<Summary, Ice> {
        let mut summary = Summary::of(&unit.seed);
        for site in &unit.sites {
            let got = self.outcome(&unit.generics, site)?;
            match site.region {
                Region::Body => {
                    if unit.clauses_only {
                        continue;
                    }
                    if summary.foreign.is_none()
                        && let Some(found) = got.foreign
                    {
                        summary.foreign = Some(Foreign {
                            via: found.via,
                            target: found.target,
                        });
                    }
                    summary.bounds.extend(got.bounds);
                    summary.calls.extend(got.calls);
                    summary.checks.extend(got.checks);
                }
                Region::Clause(_) => {
                    summary.checks.extend(got.bounds);
                    summary.checks.extend(got.checks);
                }
            }
        }
        Ok(summary)
    }

    /// The fixed point over the module's functions: the units in an order
    /// that puts callees first where it can, again until nothing changes.
    fn solve(&mut self) -> Result<(), Ice> {
        let order = self.order();
        loop {
            let mut changed = false;
            for &u in &order {
                let Some(unit) = self.units.get(u) else {
                    continue;
                };
                let Some(index) = unit.index else {
                    continue;
                };
                let summary = self.summarize(unit)?;
                let slot = self
                    .local
                    .get_mut(index)
                    .ok_or_else(|| Ice::new("a function outside its interface"))?;
                if slot.as_ref() != Some(&summary) {
                    *slot = Some(summary);
                    changed = true;
                }
            }
            if !changed {
                return Ok(());
            }
        }
    }

    /// The units in the post-order of a depth-first walk of the module's
    /// own calls, so a callee comes before its callers outside a cycle.
    fn order(&self) -> Vec<usize> {
        let unit_of: std::collections::BTreeMap<DefIndex, usize> = self
            .units
            .iter()
            .enumerate()
            .filter_map(|(u, unit)| unit.index.map(|i| (i, u)))
            .collect();
        let edges: Vec<Vec<usize>> = self
            .units
            .iter()
            .map(|unit| {
                let mut out = Vec::new();
                for site in &unit.sites {
                    let mut defs = Vec::new();
                    match &site.event {
                        Event::Use { def, dicts, .. } => {
                            defs.push(*def);
                            dict_defs(dicts, &mut defs);
                        }
                        Event::Through { dict, .. } => {
                            dict_defs(std::slice::from_ref(dict), &mut defs);
                        }
                        Event::Direct(_) | Event::Param(_) => {}
                    }
                    for def in defs {
                        if def.module == self.input.module
                            && let Some(&u) = unit_of.get(&def.index)
                        {
                            out.push(u);
                        }
                    }
                }
                out
            })
            .collect();
        let mut seen = vec![false; self.units.len()];
        let mut order = Vec::with_capacity(self.units.len());
        for start in 0..self.units.len() {
            if seen.get(start).copied().unwrap_or(true) {
                continue;
            }
            if let Some(s) = seen.get_mut(start) {
                *s = true;
            }
            let mut stack = vec![(start, 0_usize)];
            while let Some((node, next)) = stack.pop() {
                let succ = edges.get(node).and_then(|e| e.get(next)).copied();
                match succ {
                    Some(child) => {
                        stack.push((node, next.saturating_add(1)));
                        if !seen.get(child).copied().unwrap_or(true) {
                            if let Some(s) = seen.get_mut(child) {
                                *s = true;
                            }
                            stack.push((child, 0));
                        }
                    }
                    None => order.push(node),
                }
            }
        }
        order
    }

    /// The facts to record, by function.
    fn facts(&self) -> Vec<(DefIndex, Reach)> {
        self.local
            .iter_enumerated()
            .filter_map(|(index, summary)| summary.as_ref().map(|s| (index, s.reach())))
            .collect()
    }

    /// E0089 at every clause that can reach a foreign function, and at
    /// every call that checks such a contract (D-2534, D-2781), each once.
    fn diagnostics(&self) -> Result<Vec<Diagnostic>, Ice> {
        let mut out: Vec<Diagnostic> = Vec::new();
        let mut seen: BTreeSet<(u32, TextSize, TextSize, String)> = BTreeSet::new();
        for unit in &self.units {
            for site in &unit.sites {
                let got = self.outcome(&unit.generics, site)?;
                let diag = match site.region {
                    Region::Clause(clause) => {
                        let found = got.foreign.or(got.check_foreign).or_else(|| {
                            // A clause that calls a parameter's function
                            // value (D-2557).
                            (!got.calls.is_empty()).then(|| Found {
                                target: ForeignTarget::Value,
                                chain: Vec::new(),
                                via: None,
                                passed: None,
                            })
                        });
                        found.map(|found| clause_error(clause, site.span, &self.localized(found)))
                    }
                    Region::Body if !unit.clauses_only => got
                        .check_foreign
                        .map(|found| check_error(site.span, &self.localized(found))),
                    Region::Body => None,
                };
                if let Some(diag) = diag {
                    let span = diag.primary_span().unwrap_or(site.span);
                    let key = (
                        span.file.index(),
                        span.range.start(),
                        span.range.end(),
                        diag.message.clone(),
                    );
                    if seen.insert(key) {
                        out.push(diag);
                    }
                }
            }
        }
        Ok(out)
    }
}

/// Every function a dictionary holds, nested ones included.
fn dict_defs(dicts: &[Dict], out: &mut Vec<DefId>) {
    for dict in dicts {
        match dict {
            Dict::Impl { fns, .. } => {
                for f in fns {
                    out.push(f.def);
                    dict_defs(&f.dicts, out);
                }
            }
            Dict::Embedded { of, .. } => dict_defs(std::slice::from_ref(of), out),
            Dict::Tuple { elems, .. } => dict_defs(elems, out),
            Dict::Param { .. } | Dict::Dyn { .. } => {}
        }
    }
}

/// What the site's label says it reaches.
fn reached(found: &Found) -> String {
    let first = found.chain.first();
    match (&found.target, first, found.passed) {
        (ForeignTarget::Value, Some(f), Some(_)) => {
            format!("`{f}` calls this function value, which can reach any function")
        }
        (ForeignTarget::Function(p), Some(f), _) => {
            format!("`{f}` can reach the foreign function `{p}`")
        }
        (ForeignTarget::Value, Some(f), None) => {
            format!("`{f}` calls a function value, which can reach any function")
        }
        (ForeignTarget::Dyn, Some(f), _) => {
            format!("`{f}` calls through a `dyn` value, which can reach any function")
        }
        (ForeignTarget::Function(p), None, _) => format!("`{p}` is a foreign function"),
        (ForeignTarget::Value, None, _) => {
            "a call through a function value can reach any function".to_owned()
        }
        (ForeignTarget::Dyn, None, _) => {
            "a call through a `dyn` value can reach any function".to_owned()
        }
    }
}

/// The note that names the functions on the way past the first.
fn way(found: &Found) -> Option<String> {
    let (first, rest) = found.chain.split_first()?;
    if rest.is_empty() {
        return None;
    }
    let rest: Vec<String> = rest.iter().map(|f| format!("`{f}`")).collect();
    Some(format!(
        "`{first}` reaches it through {}",
        rest.join(", then ")
    ))
}

/// The help for what was found.
fn help(found: &Found) -> &'static str {
    match found.target {
        ForeignTarget::Function(_) => {
            "a contract runs in every build, so it may reach only the foreign functions that a \
             constant may use: the kernels of `std::list`, `std::map`, `std::set`, \
             `std::string`, `std::bytes`, `std::option` and the numeric modules (§11.9)"
        }
        ForeignTarget::Value => {
            "the compiler cannot know which function a value holds; name the function the \
             contract needs, so that its calls can be followed (D-2557)"
        }
        ForeignTarget::Dyn => {
            "the compiler cannot know which type a `dyn` value holds; call the function of a \
             known type by name, so that its calls can be followed (D-2557)"
        }
    }
}

/// E0089 at a clause.
fn clause_error(clause: Clause, span: Span, found: &Found) -> Diagnostic {
    let mut diag = Diagnostic::new(
        codes::CONTRACT_REACHES_FOREIGN,
        format!("{} that can reach a foreign function", clause.text()),
    )
    .with_primary(found.passed.unwrap_or(span), reached(found));
    if let Some(note) = way(found) {
        diag = diag.with_note(note);
    }
    diag.with_help(help(found))
}

/// E0089 at a call that checks a contract that can reach one (D-2781).
fn check_error(span: Span, found: &Found) -> Diagnostic {
    let label = match (found.chain.first(), &found.target) {
        (Some(f), ForeignTarget::Function(p)) => {
            format!("a contract that `{f}` checks can reach the foreign function `{p}`")
        }
        (Some(f), ForeignTarget::Value | ForeignTarget::Dyn) => {
            format!("a contract that `{f}` checks can reach any function")
        }
        (None, _) => reached(found),
    };
    let mut diag = Diagnostic::new(
        codes::CONTRACT_REACHES_FOREIGN,
        "call that checks a contract that can reach a foreign function",
    )
    .with_primary(span, label);
    if let Some(note) = way(found) {
        diag = diag.with_note(note);
    }
    diag.with_note(
        "the contract calls through a bound of its function, and this call gives the bound the \
         functions of a type that can reach a foreign function (D-2781)",
    )
    .with_help(help(found))
}

/// The walk of one body for its sites.
struct Walk<'b> {
    body: &'b Body,
    sites: Vec<Site>,
    /// The clause the whole body is, for the check of an invariant or a
    /// refined alias.
    clause: Option<Clause>,
    /// The locals that name local functions, whose bodies are walked
    /// where they are written.
    local_fns: BTreeSet<LocalId>,
}

/// What a function value is, where a call calls it or passes it.
enum Value {
    /// A closure written there, a local function, a self reference or a
    /// function named by its path.
    Known,
    /// The value of the function's parameter at this index.
    Param(u32),
    /// Anything else.
    Unknown,
}

impl<'b> Walk<'b> {
    fn new(body: &'b Body, clause: Option<Clause>) -> Self {
        let local_fns = body
            .exprs
            .iter()
            .filter_map(|e| match e.kind {
                ExprKind::LocalFn { local, .. } => Some(local),
                ExprKind::Lit(_)
                | ExprKind::Local(_)
                | ExprKind::Ctor { .. }
                | ExprKind::Call { .. }
                | ExprKind::Block { .. }
                | ExprKind::FnRef { .. }
                | ExprKind::ConstRef { .. }
                | ExprKind::Closure { .. }
                | ExprKind::SelfRef { .. }
                | ExprKind::Case { .. }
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
                | ExprKind::Contracted { .. }
                | ExprKind::Refined { .. }
                | ExprKind::CallSite(_)
                | ExprKind::Error => None,
            })
            .collect();
        Self {
            body,
            sites: Vec::new(),
            clause,
            local_fns,
        }
    }

    /// The sites of the body, in the order of evaluation, each closure's
    /// in its place.
    fn run(mut self) -> Result<Vec<Site>, Ice> {
        let mut stack: Vec<(ExprId, Region)> = vec![(self.body.value, Region::Body)];
        let mut kids = Vec::new();
        while let Some((id, region)) = stack.pop() {
            self.visit(id, region, &mut kids)?;
            stack.extend(kids.drain(..).rev());
        }
        Ok(self.sites)
    }

    fn expr(&self, id: ExprId) -> Result<&'b thir::Expr, Ice> {
        self.body
            .expr(id)
            .ok_or_else(|| Ice::new("an expression outside its body"))
    }

    /// What the function value `id` is.
    fn value(&self, id: ExprId) -> Result<Value, Ice> {
        Ok(match &self.expr(id)?.kind {
            ExprKind::Closure { .. } | ExprKind::SelfRef { .. } | ExprKind::FnRef { .. } => {
                Value::Known
            }
            ExprKind::Local(l) if self.local_fns.contains(l) => Value::Known,
            ExprKind::Local(l) => match self.body.params.iter().position(|p| p == l) {
                Some(k) => {
                    Value::Param(u32::try_from(k).map_err(|_| Ice::new("too many parameters"))?)
                }
                None => Value::Unknown,
            },
            ExprKind::Lit(_)
            | ExprKind::Ctor { .. }
            | ExprKind::Call { .. }
            | ExprKind::Block { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::Case { .. }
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
            | ExprKind::Contracted { .. }
            | ExprKind::Refined { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Error => Value::Unknown,
        })
    }

    /// The arguments of a call in `region`, for the parameters the callee
    /// calls. In a clause a parameter's value is unknown (D-2557).
    fn args(&self, args: &[ExprId], region: Region) -> Result<Box<[Arg]>, Ice> {
        args.iter()
            .map(|&e| {
                Ok(match (self.value(e)?, region) {
                    (Value::Known, _) => Arg::Known,
                    (Value::Param(k), Region::Body) => Arg::Param(k),
                    (Value::Param(_) | Value::Unknown, _) => Arg::Unknown(self.expr(e)?.span),
                })
            })
            .collect()
    }

    fn push(&mut self, event: Event, span: Span, region: Region) {
        self.sites.push(Site {
            event,
            span,
            region,
        });
    }

    /// The site of a call of `callee` with `args`, other than through a
    /// value.
    fn callee(
        &mut self,
        callee: &Callee,
        args: &[ExprId],
        span: Span,
        region: Region,
    ) -> Result<(), Ice> {
        let event = match callee {
            Callee::Fn { def, dicts, .. } => Event::Use {
                def: *def,
                dicts: dicts.clone(),
                args: self.args(args, region)?,
            },
            Callee::Iface { iface_fn, dict } => Event::Through {
                iface_fn: *iface_fn,
                dict: dict.clone(),
            },
            Callee::Dyn { .. } => Event::Direct(ForeignTarget::Dyn),
            Callee::Ctor { .. } | Callee::Value(_) => return Ok(()),
        };
        self.push(event, span, region);
        Ok(())
    }

    /// The site of a call through the value `value`, and whether the
    /// value is to be walked.
    fn call_value(
        &mut self,
        value: ExprId,
        args: &[ExprId],
        span: Span,
        region: Region,
    ) -> Result<bool, Ice> {
        if let ExprKind::FnRef { def, dicts, .. } = &self.expr(value)?.kind {
            let event = Event::Use {
                def: *def,
                dicts: dicts.clone(),
                args: self.args(args, region)?,
            };
            self.push(event, span, region);
            return Ok(false);
        }
        match self.value(value)? {
            Value::Known => {}
            Value::Param(k) if region == Region::Body => self.push(Event::Param(k), span, region),
            Value::Param(_) | Value::Unknown => {
                self.push(Event::Direct(ForeignTarget::Value), span, region);
            }
        }
        Ok(true)
    }

    /// The sites of the expression `id` itself, and its children with
    /// their regions in `kids`, in the order of evaluation.
    fn visit(
        &mut self,
        id: ExprId,
        region: Region,
        kids: &mut Vec<(ExprId, Region)>,
    ) -> Result<(), Ice> {
        let expr = self.expr(id)?;
        let span = expr.span;
        match &expr.kind {
            ExprKind::Call { callee, args } => {
                match callee {
                    Callee::Value(value) => {
                        if self.call_value(*value, args, span, region)? {
                            kids.push((*value, region));
                        }
                    }
                    Callee::Fn { .. }
                    | Callee::Ctor { .. }
                    | Callee::Iface { .. }
                    | Callee::Dyn { .. } => {
                        self.callee(callee, args, span, region)?;
                    }
                }
                kids.extend(args.iter().map(|&a| (a, region)));
            }
            ExprKind::FnRef { def, dicts, .. } => {
                let event = Event::Use {
                    def: *def,
                    dicts: dicts.clone(),
                    args: Box::default(),
                };
                self.push(event, span, region);
            }
            ExprKind::Binary { lhs, rhs, imp, .. } => {
                if let OpImpl::Call(callee) = imp {
                    self.callee(callee, &[*lhs, *rhs], span, region)?;
                }
                kids.push((*lhs, region));
                kids.push((*rhs, region));
            }
            ExprKind::Neg { operand, imp } => {
                if let OpImpl::Call(callee) = imp {
                    self.callee(callee, &[*operand], span, region)?;
                }
                kids.push((*operand, region));
            }
            ExprKind::Interpolate { parts } => {
                for part in parts {
                    if let InterpPart::Value { expr, show, .. } = part {
                        if let Some(callee) = show {
                            self.callee(callee, &[*expr], span, region)?;
                        }
                        kids.push((*expr, region));
                    }
                }
            }
            ExprKind::Contracted {
                body: inner,
                contract,
            } => {
                let (pre, post) = self
                    .clause
                    .map_or((Clause::Requires, Clause::Ensures), |c| (c, c));
                // A message after `as` is built only once its check has
                // failed, so it may reach any function (D-2839).
                for clause in &contract.requires {
                    kids.push((clause.cond, Region::Clause(pre)));
                }
                // A measure is never evaluated (D-2628, D-2783).
                kids.push((*inner, region));
                for clause in &contract.ensures {
                    kids.push((clause.cond, Region::Clause(post)));
                }
            }
            ExprKind::Lit(_)
            | ExprKind::Local(_)
            | ExprKind::Ctor { .. }
            | ExprKind::Block { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::SelfRef { .. }
            | ExprKind::Case { .. }
            | ExprKind::Field { .. }
            | ExprKind::Record { .. }
            | ExprKind::RecordUpdate { .. }
            | ExprKind::Tuple(_)
            | ExprKind::List { .. }
            | ExprKind::Not(_)
            | ExprKind::Panic { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::Refined { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Error => {
                kids.extend(expr.kind.children().into_iter().map(|e| (e, region)));
            }
        }
        Ok(())
    }
}
