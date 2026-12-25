//! The pairs of a type and an interface that the verified modules use
//! (§13.14.4, D-2577): which they are, what a run finds of each, and which get
//! a line of `cheby.proofs` (D-2990).
//!
//! A verified module uses a pair where it makes a package of the interface for
//! the type: for a bound, or for a `dyn` value (D-2993). The proof states each
//! function of the interface once, for every type argument (D-2994).

use std::collections::{BTreeMap, BTreeSet};

use cheby_driver::proofs::{Hasher, Pair, Pairs};
use cheby_driver::{Error, VerifyPlan};
use cheby_iface::{DefId, ItemSig, ModuleId, PackageId, TyKind, Vis};
use cheby_types::checks::self_uses;
use cheby_types::thir::{self, Body, Dict};
use rustc_hash::FxHashMap;

use super::definitions::Solver;
use super::encode::{self, Facts, Kind, Laws, Obligation, Settled};
use super::program::Program;
use super::prove::{self, Outcome};
use super::quiet::{Leans, Walk};
use super::vacuity;

/// A pair of an interface and a type that a verified module uses.
#[derive(Debug)]
pub(crate) struct Used {
    pub(crate) iface: DefId,
    pub(crate) ty: DefId,
    /// The first expression that hands on a package of it.
    span: cheby_diag::Span,
    /// Whether a module that the run was asked about uses it.
    pub(crate) selected: bool,
    /// The functions of the interface, those of the interfaces that it embeds
    /// included.
    iface_fns: Vec<DefId>,
    /// The type's functions that satisfy them, by their names.
    fns: BTreeMap<&'static str, DefId>,
}

/// The pairs that a dictionary makes packages of, those in it included.
fn in_dict(program: &Program<'_>, dict: &Dict, out: &mut Vec<(DefId, DefId)>) {
    let mut stack = vec![(dict, None)];
    while let Some((dict, embedded)) = stack.pop() {
        match dict {
            Dict::Impl { iface, ty, fns } => {
                if let TyKind::Named { def, .. } = program.kind(*ty) {
                    out.push((embedded.unwrap_or(*iface), *def));
                }
                let held = fns.iter().flat_map(|f| f.dicts.iter());
                stack.extend(held.map(|dict| (dict, None)));
            }
            // The package that an interface embeds is one of its own.
            Dict::Embedded { of, iface } => stack.push((of, embedded.or(Some(*iface)))),
            Dict::Tuple { elems, .. } => stack.extend(elems.iter().map(|dict| (dict, None))),
            Dict::Param { .. } | Dict::Dyn { .. } => {}
        }
    }
}

/// The pairs that the verified `modules` use, each module with whether the run
/// was asked about it, in the order of their first use. A pair without a
/// contract, of the interface or of the type's functions, has nothing to prove.
pub(crate) fn used(program: &Program<'_>, modules: &[(ModuleId, bool)]) -> Vec<Used> {
    let mut out: Vec<Used> = Vec::new();
    let mut known: FxHashMap<(DefId, DefId), Option<usize>> = FxHashMap::default();
    for &(module, selected) in modules {
        let fns = program.module_fns(module).into_iter();
        let fns = fns.chain(program.module_checks(module));
        let consts = program.input.bodies(module).map(|m| m.consts.iter());
        let bodies: Vec<&Body> = fns
            .filter_map(|f| f.body.as_ref())
            .chain(consts.into_iter().flatten().map(|c| &c.body))
            .collect();
        for expr in bodies.into_iter().flat_map(|body| &body.exprs) {
            let mut found = Vec::new();
            for dict in thir::held_dicts(&expr.kind) {
                in_dict(program, dict, &mut found);
            }
            for (iface, ty) in found {
                let at = *known.entry((iface, ty)).or_insert_with(|| {
                    let pair = one(program, iface, ty, expr.span)?;
                    out.push(pair);
                    out.len().checked_sub(1)
                });
                if let Some(pair) = at.and_then(|at| out.get_mut(at)) {
                    pair.selected |= selected;
                }
            }
        }
    }
    out
}

/// The pairs of std (D-3042): each interface of std whose functions have a
/// clause, with each type of std or the language that satisfies it, by path. No
/// verified module of std uses them, so std's file has every one that proves.
/// An interface without a clause has none: what a function of std requires, it
/// checks on its own (D-2787).
pub(crate) fn of_std(program: &Program<'_>) -> Vec<Used> {
    let mut ifaces = Vec::new();
    let mut types = Vec::new();
    for (module, info) in program.input.modules().iter() {
        if info.package != PackageId::STD && module != ModuleId::BUILTIN {
            continue;
        }
        let Some(own) = program.input.interfaces().get(module) else {
            continue;
        };
        for (index, item) in own.items.iter_enumerated() {
            let def = DefId::new(module, index);
            match &item.sig {
                ItemSig::Interface(_) => ifaces.push(def),
                ItemSig::Type(_) if item.vis != Vis::Priv => types.push(def),
                ItemSig::Type(_)
                | ItemSig::Fn(_)
                | ItemSig::Ctor(_)
                | ItemSig::Alias(_)
                | ItemSig::Const(_)
                | ItemSig::InterfaceFn(_)
                | ItemSig::Test
                | ItemSig::Error => {}
            }
        }
    }
    let mut out: Vec<Used> = Vec::new();
    for &iface in &ifaces {
        for &ty in &types {
            let Some(first) = program.iface_fns(iface).first().copied() else {
                continue;
            };
            let span = program.item(first).and_then(|item| item.span);
            if let Some(span) = span
                && let Some(mut pair) = one(program, iface, ty, span)
                && pair.has_law(program)
                && pair.satisfies(program)
            {
                pair.selected = true;
                out.push(pair);
            }
        }
    }
    out.sort_by_key(|pair| pair.names(program));
    out
}

fn one(program: &Program<'_>, iface: DefId, ty: DefId, span: cheby_diag::Span) -> Option<Used> {
    let iface_fns = program.iface_fns(iface);
    let mut fns = BTreeMap::new();
    for &f in &iface_fns {
        let name = program.item(f)?.name;
        fns.insert(program.text(name), program.type_fn(ty, name)?);
    }
    let pair = Used {
        iface,
        ty,
        span,
        selected: false,
        iface_fns,
        fns,
    };
    let asks = pair.fns.values().any(|&def| program.asks(def));
    (asks || pair.has_law(program)).then_some(pair)
}

/// The type's functions that the clauses of the interfaces of `pairs` call on
/// `Self`.
pub(crate) fn on_self(program: &Program<'_>, pairs: &[Used]) -> Vec<DefId> {
    let mut out = Vec::new();
    for pair in pairs {
        for uses in pair.uses(program) {
            for f in uses.calls {
                out.extend(pair.of(program, f));
            }
        }
    }
    out
}

/// What a run found of a pair.
#[derive(Debug)]
pub(crate) struct Found {
    pub(crate) settled: Settled,
    /// Whether std's own proof file decided it (D-3042).
    is_std: bool,
    /// Why its checks stay, when no error says it.
    why: Option<String>,
    pub(crate) obligations: Vec<(Obligation, Outcome)>,
    pub(crate) views: FxHashMap<String, super::sorts::CtorView>,
    /// The functions of std that the proof assumes not to overflow (D-2544).
    pub(crate) unchecked: BTreeSet<String>,
    /// The verified items whose proofs stand behind this one (D-3050).
    pub(crate) leans: Leans,
    laws: Laws,
}

/// Proves `used`, those that need the proof of another pair after it, and adds
/// what it found to `facts`.
pub(crate) fn prove_all(
    program: &Program<'_>,
    facts: &mut Facts,
    used: Vec<Used>,
    own: Option<PackageId>,
    solver: Solver<'_>,
) -> Vec<(Used, Found)> {
    let mut met: Vec<(Used, Found)> = Vec::with_capacity(used.len());
    for pair in used {
        let found = pair.prove(program, facts, own, solver);
        met.push((pair, found));
    }
    let settled = |facts: &mut Facts, met: &[(Used, Found)]| {
        for (pair, found) in met {
            facts.pairs.insert((pair.iface, pair.ty), found.settled);
        }
    };
    settled(facts, &met);
    let mut progress = true;
    while progress {
        progress = false;
        for (pair, found) in &mut met {
            let lacks_law = found.laws.values().any(|proved| !proved);
            if lacks_law && found.settled != Settled::Proved {
                *found = pair.prove(program, facts, own, solver);
                progress |= found.settled == Settled::Proved;
            }
        }
        settled(facts, &met);
    }
    met
}

impl Found {
    /// Whether this run proved the pair, and no file did.
    pub(crate) fn is_own_proof(&self) -> bool {
        self.settled == Settled::Proved && !self.is_std
    }
}

impl Used {
    /// The type's function that satisfies `iface_fn`.
    fn of(&self, program: &Program<'_>, iface_fn: DefId) -> Option<DefId> {
        self.fns.get(program.short_name(iface_fn)).copied()
    }

    /// The interface and the type.
    pub(crate) const fn key(&self) -> (DefId, DefId) {
        (self.iface, self.ty)
    }

    /// The type's functions of whose results the interface promises something.
    pub(crate) fn promised(&self, program: &Program<'_>) -> Vec<DefId> {
        self.iface_fns
            .iter()
            .filter(|&&f| program.iface_ensures_of(f).is_some())
            .filter_map(|&f| self.of(program, f))
            .collect()
    }

    /// What the proof of the pair states, by the functions of the interface.
    pub(crate) fn stated(
        &self,
        program: &Program<'_>,
        facts: &Facts,
        level: encode::Level,
    ) -> Vec<encode::Stated> {
        self.iface_fns
            .iter()
            .filter(|&&f| self.of(program, f).is_some())
            .map(|&f| encode::pair_obligations(program, facts, level, f, &self.fns, self.span))
            .collect()
    }

    /// How each clause of the interface uses the package of `Self`.
    fn uses(&self, program: &Program<'_>) -> Vec<cheby_types::checks::SelfUses> {
        let mut out = Vec::new();
        for &f in &self.iface_fns {
            for (body, contract) in [program.iface_requires_of(f), program.iface_ensures_of(f)]
                .into_iter()
                .flatten()
            {
                let ensures = contract.ensures.iter().map(|c| c.cond);
                let clauses = contract.requires.iter().map(|c| c.cond).chain(ensures);
                out.extend(clauses.map(|cond| self_uses(body, cond)));
            }
        }
        out
    }

    /// Whether a function of the interface has a clause or a refined alias.
    fn has_law(&self, program: &Program<'_>) -> bool {
        self.iface_fns.iter().any(|&f| {
            program
                .iface_fn_sig(f)
                .is_some_and(|sig| sig.contract.is_some())
        })
    }

    /// Whether the type's functions have the signatures of the interface's, for
    /// the type with its own type parameters (§8.2).
    fn satisfies(&self, program: &Program<'_>) -> bool {
        self.iface_fns.iter().all(|&f| {
            self.of(program, f)
                .is_some_and(|def| encode::satisfies(program, def, f, self.ty))
        })
    }

    /// The names of the type and the interface, such as `` `Money` ``.
    fn names(&self, program: &Program<'_>) -> (String, String) {
        (program.path(self.ty), program.path(self.iface))
    }

    /// Why the prover has nothing to say of the pair, when it has not
    /// (D-2994).
    fn unsaid(&self, program: &Program<'_>) -> Option<String> {
        if self.iface_fns.iter().any(|&f| program.iface_wraps(f)) {
            return Some("the interface wraps function values at a call".to_owned());
        }
        let uses = self.uses(program);
        if uses.iter().any(|u| u.hands_on) {
            return Some("a clause of the interface hands on the functions of the type".to_owned());
        }
        let calls = uses.iter().any(|u| !u.calls.is_empty());
        let outside = self.fns.values().find(|&&def| {
            program
                .fn_sig(def)
                .and_then(|sig| sig.reach.as_deref())
                .is_some_and(|reach| {
                    reach.foreign.is_some() || !reach.bounds.is_empty() && !program.is_whole_std()
                })
        });
        if calls && let Some(&def) = outside {
            // The build then leaves the clause out (D-2574, D-2864).
            return Some(format!(
                "a clause of the interface calls the type's functions, and `{}` may reach \
                 foreign code",
                program.path(def)
            ));
        }
        None
    }

    /// Whether no error is worth reporting: another package declares both the
    /// type and the interface, so nobody here can mend them (D-2997).
    fn is_foreign(&self, program: &Program<'_>, own: Option<PackageId>) -> bool {
        let package = program.package(self.ty);
        package != own && package == program.package(self.iface)
    }

    /// Proves the pair.
    pub(crate) fn prove(
        &self,
        program: &Program<'_>,
        facts: &Facts,
        own: Option<PackageId>,
        solver: Solver<'_>,
    ) -> Found {
        if let Some(holds) = program.std_pair(self.iface, self.ty) {
            let why = "the standard library's own proofs do not have it";
            return Found {
                settled: if holds {
                    Settled::Proved
                } else {
                    Settled::Kept
                },
                is_std: true,
                why: (!holds).then(|| why.to_owned()),
                obligations: Vec::new(),
                views: FxHashMap::default(),
                unchecked: BTreeSet::new(),
                leans: Leans::default(),
                laws: Laws::new(),
            };
        }
        let mut found = Found {
            settled: Settled::Kept,
            is_std: false,
            why: self.unsaid(program),
            obligations: Vec::new(),
            views: FxHashMap::default(),
            unchecked: BTreeSet::new(),
            leans: Leans::default(),
            laws: Laws::new(),
        };
        if found.why.is_some() {
            return found;
        }
        let (ty, iface) = (program.short_name(self.ty), program.short_name(self.iface));
        for &f in &self.iface_fns {
            let Some(def) = self.of(program, f) else {
                continue;
            };
            let own_fn = program.fn_def(def).filter(|_| program.package(def) == own);
            let span = own_fn.map_or(self.span, |f| f.span);
            let stated = encode::pair_obligations(program, facts, solver.level, f, &self.fns, span);
            let mut obligations = stated.obligations;
            for o in &mut obligations {
                if o.kind == Kind::Satisfiable {
                    continue;
                }
                o.message = format!("`{ty}` may break the contract of `{iface}`: {}", o.message);
                o.label = if own_fn.is_some() {
                    format!("`{ty}` meets `{iface}` with this function")
                } else {
                    format!("this uses `{ty}` as `{iface}`")
                };
                o.span = span;
                o.check = None;
            }
            let mut outcomes = prove::run(solver.asked, &obligations, &stated.views, solver.jobs);
            vacuity::settle(&obligations, &mut outcomes);
            found
                .obligations
                .extend(obligations.into_iter().zip(outcomes));
            found.views.extend(stated.views);
            found.unchecked.extend(stated.unchecked);
            found.leans.extend(&stated.leans);
            found.laws.extend(stated.laws);
        }
        let proved = found.obligations.iter().all(|(_, o)| o.stands());
        if proved {
            found.settled = Settled::Proved;
        } else if program.is_whole_std() {
            // The pair keeps its checks, which a test of std lists (D-3042).
            let first = found.obligations.iter().find(|(_, o)| !o.stands());
            found.why = first.map(|(o, _)| o.message.clone());
            found.obligations.clear();
        } else if self.is_foreign(program, own) {
            found.obligations.clear();
            found.why = Some("it is not proved, and another package declares both".to_owned());
        } else {
            found.settled = Settled::Reported;
        }
        found
    }

    /// Walks what the build evaluates no more once the pair is proved: the
    /// `ensures` clauses of the interface, and what the type's functions
    /// require (D-2992, D-2994).
    pub(crate) fn walk(&self, program: &Program<'_>, walk: &mut Walk<'_, '_>) {
        for &f in &self.iface_fns {
            if let Some((body, contract)) = program.iface_ensures_of(f) {
                walk.interface(f, body, contract, &self.fns);
            }
        }
        walk.functions(self.fns.values().copied());
    }
}

/// What a run writes of the pairs.
#[derive(Debug, Default)]
pub(crate) struct Written {
    pub(crate) lines: Pairs,
    /// The pairs that only modules use which the run was not asked about: their
    /// lines stay as they are.
    pub(crate) others: BTreeSet<Pair>,
    /// The pairs that std's own proof file has, as the report names them: a
    /// package proves none of them again and writes no line (D-3042).
    pub(crate) of_std: Vec<String>,
    /// The pairs whose checks stay, with the reason, as sentences.
    pub(crate) kept: Vec<String>,
}

/// The functions of the verified modules that the proofs of `pairs` read as
/// definitions, with the type's functions themselves.
pub(crate) fn definitions(
    program: &Program<'_>,
    plan: &VerifyPlan,
    hasher: &Hasher<'_>,
    pairs: &[(Used, Found)],
) -> Result<BTreeSet<DefId>, Error> {
    let mut out = BTreeSet::new();
    for (pair, _) in pairs.iter().filter(|(_, f)| f.is_own_proof()) {
        out.extend(pair.rests(program, plan, hasher)?);
    }
    out.retain(|def| plan.verified.contains(&program.module_path(def.module)));
    Ok(out)
}

impl Used {
    fn rests(
        &self,
        program: &Program<'_>,
        plan: &VerifyPlan,
        hasher: &Hasher<'_>,
    ) -> Result<BTreeSet<DefId>, Error> {
        let mut out: BTreeSet<DefId> = self.fns.values().copied().collect();
        if let Some((_, proof)) = hasher.pair(self.iface, self.ty, plan.level, plan.target)? {
            let named = proof.definitions.into_iter();
            out.extend(named.filter_map(|(module, name)| program.function(module, &name)));
        }
        Ok(out)
    }
}

/// The pairs of `pairs` whose proofs count for nothing, with the reason: one
/// rests on a definition that does not end (D-2996), on what an item promises
/// that is not proved (D-3050), or on the law of a pair of these (D-3044).
fn fallen(
    program: &Program<'_>,
    plan: &VerifyPlan,
    hasher: &Hasher<'_>,
    pairs: &[(Used, Found)],
    of: &super::lines::Found,
) -> Result<BTreeMap<(DefId, DefId), String>, Error> {
    let mut out = BTreeMap::new();
    for (pair, found) in pairs.iter().filter(|(_, f)| f.is_own_proof()) {
        let rests = pair.rests(program, plan, hasher)?;
        let why = if let Some(def) = rests.iter().find(|def| of.unsound.contains(def)) {
            let path = program.path(*def);
            format!("it rests on `{path}`, whose recursion may not end")
        } else if !found.leans.hold(&of.failed) {
            "a clause calls a function that is not proved".to_owned()
        } else {
            continue;
        };
        out.insert((pair.iface, pair.ty), why);
    }
    let mut more = true;
    while more {
        more = false;
        for (pair, found) in pairs.iter().filter(|(_, f)| f.is_own_proof()) {
            let key = (pair.iface, pair.ty);
            if out.contains_key(&key) {
                continue;
            }
            if let Some((iface, ty)) = found.laws.keys().find(|law| out.contains_key(law)) {
                let (ty, iface) = (program.path(*ty), program.path(*iface));
                let why =
                    format!("it rests on the pair of `{ty}` and `{iface}`, which is not proved");
                out.insert(key, why);
                more = true;
            }
        }
    }
    Ok(out)
}

/// The lines of `pairs`: without those whose proof rests on a definition that
/// does not end (D-2996), and those of a pair whose clauses may panic where a
/// build would leave them out (D-2963).
pub(crate) fn written(
    program: &Program<'_>,
    plan: &VerifyPlan,
    hasher: &Hasher<'_>,
    pairs: &[(Used, Found)],
    of: &super::lines::Found,
    walk: &Walk<'_, '_>,
) -> Result<Written, Error> {
    let mut out = Written::default();
    let fallen = fallen(program, plan, hasher, pairs, of)?;
    for (pair, found) in pairs {
        let (ty, iface) = pair.names(program);
        if !pair.selected {
            out.others.insert(Pair {
                ty,
                interface: iface,
            });
            continue;
        }
        let why = match found.settled {
            Settled::Reported => continue,
            Settled::Kept => found.why.clone(),
            Settled::Proved if found.is_std => {
                out.of_std.push(format!("`{ty}` as `{iface}`"));
                continue;
            }
            Settled::Proved => {
                let mut walk = walk.fresh();
                pair.walk(program, &mut walk);
                if let Some(why) = fallen.get(&(pair.iface, pair.ty)) {
                    Some(why.clone())
                } else if walk.is_quiet(&of.failed) {
                    None
                } else {
                    Some(match walk.unverified.first() {
                        Some(def) => format!("a clause may panic in `{}`", program.path(*def)),
                        None => "a clause may panic".to_owned(),
                    })
                }
            }
        };
        if let Some(why) = why {
            out.kept.push(format!("of `{ty}` as `{iface}`: {why}"));
        } else if let Some((pair, proof)) =
            hasher.pair(pair.iface, pair.ty, plan.level, plan.target)?
        {
            out.lines.insert(pair, proof.hash);
        }
    }
    Ok(out)
}
