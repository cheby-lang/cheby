//! The encoding of verified functions into queries for the solver
//! (§13.14.1): each obligation of a function is one query, true when the
//! solver answers `unsat`.
//!
//! A function's body is executed symbolically over SMT terms. A `let` binds
//! a fresh constant to its value, a `case` is a chain of `ite` over the
//! conditions under which each arm is taken, and every check the body makes
//! is an obligation under the path that reaches it, after which the path
//! assumes it held (§13.14.1, D-2345, D-2548):
//!
//! - a call by name proves the callee's `requires` clauses and the refined
//!   aliases of its parameters, and reads the result as an unknown value
//!   that meets the callee's `ensures` clauses and the refined alias of its
//!   return type (D-2346), whatever the callee's effects;
//! - the function's own `ensures` clauses and refined return type are proved
//!   of the value of every path, tail calls included (D-2533);
//! - a construction proves the refined aliases of its fields and the type's
//!   invariant (D-2335, D-2555);
//! - an annotated binding and a closure's parameter prove their refined
//!   aliases (D-2523, D-2556);
//! - `assert`, `let assert`, `panic` and `todo`, division and remainder by
//!   zero, shifts out of range, `==` that reaches a function value or a
//!   handle, and at the strict level integer overflow (D-2347, D-2548);
//! - a `decreases` measure is proved to shrink at each call in its
//!   recursion group (D-2351, D-2543).
//!
//! Conditions of contracts, invariants and refined aliases are closed terms:
//! a function they call is a definition in the logic when it terminates,
//! which `definitions.rs` settles for one with a measure (D-2961), and an
//! unknown function of its arguments otherwise, whose contract is assumed
//! (D-2349, D-2351). A fact on a path is sure when such a definition has it
//! too, and not when a check that the body made has given it: a proof that a
//! recursion ends may have to tell the two apart (D-2961). A closure's and a
//! local function's bodies are proved where they are written, for every
//! argument, under a fresh condition that says the body runs (D-2350).
//!
//! A construct the encoding does not handle makes its value unknown, which
//! is sound, and an obligation that needs it is not proved.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use cheby_diag::Span;
use cheby_driver::Target;
use cheby_iface::{DefId, ItemSig, ModuleId, Refine, Ty, TyKind, builtin};
use cheby_resolve::LocalId;
use cheby_types::thir::{
    self, BinOpKind, Body, Callee, Check, Contract, Dict, ExprId, ExprKind, InterpPart, ListItem,
    Lit, OpImpl, PanicKind, Pat, PatKind, Stmt,
};
use rustc_hash::{FxHashMap, FxHashSet};

mod compared;
mod extra;
mod flows;
mod locals;
mod models;
mod pairs;
mod parts;
mod same;
mod vacuity;
mod values;

use std::rc::Rc;

pub(crate) use self::compared::{Reach, compared, reach};
pub(crate) use self::flows::field_tys;
use self::flows::{Crossing, Flow};
pub(crate) use self::locals::evaluated;
use self::models::{Inlined, Passed};
use self::pairs::PairProof;
pub(crate) use self::pairs::{Laws, SelfFns, Settled, pair_obligations, satisfies};
pub(crate) use self::same::same;
pub(crate) use self::vacuity::{Vacuity, returns};
use super::order;
use super::program::Program;
use super::quiet::{Leans, Walk};
use super::smt::{self, and, app, eq, implies, ite, not, or, sym};
use super::sorts::{CtorView, SortKind, Sorts, Unsupported, subst};
use super::std_models::Model;

/// The limit of the solver's steps per obligation, Z3's `rlimit`, the same
/// on every machine (D-2348).
pub(crate) const RLIMIT: u64 = 10_000_000;

/// What `Int` means in a proof (D-2347).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    /// The mathematical integers: overflow is no obligation.
    First,
    /// The range of the target's `Int`.
    Strict(Target),
}

impl Level {
    /// The level's name in a report.
    #[must_use]
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::First => "the first level",
            Self::Strict(Target::Native) => "the strict level for native",
            Self::Strict(Target::Js) => "the strict level for js",
        }
    }
}

/// What an obligation proves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A callee's `requires` clause or a refined alias of its parameter.
    Precondition,
    /// The function's `ensures` clause or refined return type.
    Postcondition,
    /// A type's invariant or a refined field at a construction.
    Invariant,
    /// `assert`, an annotated binding or a closure's refined parameter.
    Assertion,
    /// The pattern of a `let assert`.
    Pattern,
    /// `panic` or `todo` is not reached.
    Panic,
    /// A divisor is not zero.
    Division,
    /// A shift amount is in range.
    Shift,
    /// Integer arithmetic stays in its type's range: at the strict level, and
    /// at the first where a condition or a definition needs the value of
    /// sized arithmetic (D-3000).
    Overflow,
    /// `==` reaches no function value or handle.
    Equality,
    /// A `decreases` measure shrinks.
    Termination,
    /// A rule of verified modules, such as a function with a `requires`
    /// clause used as a value (D-2350): never proved.
    Rule,
    /// A contract can hold where the proofs after it take it for granted: an
    /// error when the solver shows it cannot, since every obligation would
    /// then hold (D-2671, D-3060).
    Satisfiable,
    /// A changed body means the same as the one it was made from (D-3066):
    /// stated by `--mutate` alone.
    Same,
}

impl Kind {
    /// The word of a place in `cheby.proofs` (D-2537).
    #[must_use]
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Precondition => "requires",
            Self::Postcondition => "ensures",
            Self::Invariant => "invariant",
            Self::Assertion => "assert",
            Self::Pattern => "let-assert",
            Self::Panic => "panic",
            Self::Division => "division",
            Self::Shift => "shift",
            Self::Overflow => "overflow",
            Self::Equality => "equality",
            Self::Termination => "decreases",
            Self::Rule => "rule",
            Self::Satisfiable => "satisfiable",
            Self::Same => "same",
        }
    }
}

/// A parameter of the proved function, whose value a counterexample names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Input {
    pub(crate) name: String,
    pub(crate) smt: String,
    pub(crate) ty: Ty,
    /// Whether Cheby may have a literal for its values: a `Bytes` has none,
    /// though the solver shows one as a list.
    pub(crate) written: bool,
}

/// One obligation and the query that proves it.
#[derive(Clone, Debug)]
pub(crate) struct Obligation {
    /// The function or check it belongs to.
    pub(crate) function: DefId,
    pub(crate) kind: Kind,
    /// The error's message when it is not proved.
    pub(crate) message: String,
    /// The label at `span`.
    pub(crate) label: String,
    pub(crate) span: Span,
    /// The check whose line it belongs to (D-2880).
    pub(crate) check: Option<Check>,
    /// The conditions whose evaluation makes it.
    pub(crate) inside: Vec<Inside>,
    /// The query, or why it cannot be stated.
    pub(crate) query: Result<String, Unsupported>,
    /// For the measure of a call, the query without what checks and
    /// contracts say, whose proof makes the function a definition (D-2961).
    pub(crate) alone: Option<String>,
    /// The query that confirms a counterexample once the values it names
    /// are added: that every run with them reaches the check and fails it
    /// (D-2852). `None` when the query cannot be stated.
    pub(crate) confirm: Option<String>,
    /// The proved function's parameters, for a counterexample; empty when
    /// a test could not reach the obligation with them alone.
    pub(crate) inputs: Vec<Input>,
    /// The contracts of functions outside the verified modules that the
    /// query assumes (D-2349).
    pub(crate) assumed: Vec<String>,
    /// Whether a call of the function with the inputs reaches it: a
    /// counterexample is then a test (D-2547).
    pub(crate) testable: bool,
    /// Whether no check of the build finds what breaks it, though the proofs
    /// after it assume it (D-3004, D-3050).
    pub(crate) unchecked: bool,
    /// The query with what the calls of the function's own conditions promise
    /// and nothing proves (D-3050): a proof of it is none, and says why there
    /// is none.
    pub(crate) promised: Option<Promised>,
    /// For [`Kind::Satisfiable`], what tells whose fault it is.
    pub(crate) vacuity: Option<Vacuity>,
}

/// A query that takes for granted what nothing proves, and the paths of the
/// functions that promise it.
#[derive(Clone, Debug)]
pub(crate) struct Promised {
    pub(crate) query: String,
    pub(crate) by: Vec<String>,
}

/// What stands behind the promises of the calls in the condition that is being
/// evaluated: a check may evaluate it where nothing checks those calls
/// (D-2575, D-3050).
#[derive(Debug)]
struct Clause {
    /// The functions whose promises nothing proves. With one of them, a
    /// promise of any call is no fact, since a broken value goes on into the
    /// next call.
    broken: BTreeSet<DefId>,
    /// The verified items that must be proved without exception.
    leans: Leans,
    /// Whether it is a measure, which no build evaluates.
    measure: bool,
}

/// Whether what the functions passed to calls promise is left out of what is
/// known of the results, since nothing proves it (D-3050).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Withheld {
    Nothing,
    /// Something was left out.
    LeftOut,
    /// It is let in, for a fact that no proof has.
    LetIn,
}

/// A condition of the path to the current point.
#[derive(Clone, Debug)]
struct Cond {
    holds: String,
    /// Whether the condition decides that the point is reached: a branch, or
    /// the precondition of the proved function. The others are what a check
    /// or a contract says once the run is past it, which a definition in the
    /// logic, a closed term without checks, does not know (D-2961).
    sure: bool,
}

/// What holds on a path.
#[derive(Clone, Debug)]
struct Fact {
    path: Vec<String>,
    holds: String,
    /// As [`Cond::sure`]: whether it holds of the closed term too.
    sure: bool,
    /// The condition whose calls promise it, when nothing proves the promise:
    /// no query of a proof has the fact (D-3050).
    promise: Option<Rc<Clause>>,
    /// Whether it says what a call kept, so that a run that is past it had
    /// arguments for which the call can return.
    kept: bool,
}

impl Fact {
    /// What holds on every path, of every value of the solver.
    fn always(holds: String) -> Self {
        Self {
            path: Vec::new(),
            holds,
            sure: true,
            promise: None,
            kept: false,
        }
    }

    /// The fact where the conditions `known` hold.
    fn on(&self, known: &FxHashSet<&str>) -> String {
        let path: Vec<String> = self
            .path
            .iter()
            .filter(|c| !known.contains(c.as_str()))
            .cloned()
            .collect();
        implies(&and(&path), &self.holds)
    }
}

/// An obligation before its query is assembled.
#[derive(Clone, Debug)]
struct Pending {
    kind: Kind,
    /// The check it belongs to, `None` for a rule or a termination.
    check: Option<Check>,
    message: String,
    label: String,
    span: Span,
    goal: Result<String, Unsupported>,
    pc: Vec<Cond>,
    facts: usize,
    decls: usize,
    in_closure: bool,
    /// The constants a counterexample fixes besides the inputs.
    args: Vec<String>,
    /// The clauses that were being evaluated.
    inside: Vec<Inside>,
    /// As [`Obligation::unchecked`].
    unchecked: bool,
    /// Where the contract starts that [`Kind::Satisfiable`] asks about.
    start: Option<vacuity::Start>,
}

/// What an obligation belongs to besides its own check: a condition whose
/// evaluation makes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Inside {
    /// The `requires` clauses of the proved function, or of a local one.
    Requires(Option<LocalId>),
    /// The condition of an `ensures` clause, of an `assert`.
    Check(Check),
}

/// A condition that a check evaluates, written outside the body that makes
/// the check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Condition {
    /// The condition of a refined alias.
    Alias(DefId),
    /// The invariant of a constructor's type.
    Invariant(DefId),
    /// The `requires` clauses of a top-level function.
    Requires(DefId),
    /// Those of a local function.
    Local(LocalId),
}

/// The measure that the calls of a recursion group are compared with.
#[derive(Clone, Debug)]
enum Measure {
    /// The function has no `decreases` clause.
    Absent,
    /// Its value where the function is entered.
    Known(Vec<String>),
    /// It has one, but a call here cannot be compared with it: why.
    Missing(&'static str),
}

/// Where a `case`'s subject came from, for structural recursion: the index
/// of the parameter it is part of.
type Origins = FxHashMap<LocalId, usize>;

/// A name a pattern binds, with its term and its type.
type Bound = (LocalId, String, Ty);

/// A field that a record update replaces: the steps of its path, and its new
/// value.
type Replaced<'b> = (Vec<&'b [(DefId, u32)]>, String);

/// A local function in scope.
#[derive(Clone, Copy, Debug)]
struct LocalFn<'b> {
    local: LocalId,
    params: &'b [thir::Param],
    contract: Option<&'b Contract>,
}

/// The scope of one body: what its locals hold.
#[derive(Clone, Debug)]
struct Frame<'b> {
    body: &'b Body,
    env: FxHashMap<LocalId, String>,
    local_fns: FxHashMap<LocalId, LocalFn<'b>>,
    /// What the function values in each local accept, whose calls prove
    /// their arguments (D-2546, D-2888).
    flows: FxHashMap<LocalId, Flow>,
    /// The functions that the parameters of a std function's body stand for,
    /// when the body is read in place of a call (D-2935).
    passed: FxHashMap<LocalId, Rc<Passed<'b>>>,
    /// The closures that a `let` binds to a name (D-3052).
    closures: FxHashMap<LocalId, Rc<Passed<'b>>>,
    /// The type arguments of a generic callee's body.
    subst: Vec<Ty>,
    /// In the contract of an interface that a pair is proved to keep, the
    /// type's functions that its calls on `Self` are of.
    of_self: Option<Rc<SelfFns>>,
}

impl<'b> Frame<'b> {
    fn new(body: &'b Body) -> Self {
        Self {
            body,
            env: FxHashMap::default(),
            local_fns: FxHashMap::default(),
            flows: FxHashMap::default(),
            passed: FxHashMap::default(),
            closures: FxHashMap::default(),
            subst: Vec::new(),
            of_self: None,
        }
    }

    fn expr(&self, id: ExprId) -> Result<&'b thir::Expr, Unsupported> {
        self.body
            .expr(id)
            .ok_or_else(|| Unsupported("an expression out of range".to_owned()))
    }
}

/// The state of a logic function.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Logic {
    /// Being defined: a call of it inside its own definition is recursion.
    Defining,
    Done,
}

/// What the encoder knows of the package's functions, computed once.
#[derive(Clone, Debug, Default)]
pub(crate) struct Facts {
    /// The recursion group of each function of the program.
    group: FxHashMap<DefId, usize>,
    groups: Vec<Vec<DefId>>,
    /// The functions that only call themselves, and whose self calls take
    /// smaller parts of their parameters (D-2351, D-2889).
    structural: FxHashSet<DefId>,
    /// The functions of verified modules that a contract, an invariant or
    /// the condition of a refined alias calls, directly or through others.
    in_contracts: FxHashSet<DefId>,
    verified: FxHashSet<ModuleId>,
    /// The types that a refined alias of the program names.
    refined: Vec<Ty>,
    /// The functions with a measure that the logic may read as definitions,
    /// since their recursion is proved to end without reading them (D-2961).
    defined: FxHashMap<DefId, Ends>,
    /// The pairs of an interface and a type that the verified modules use, once
    /// the run has tried to prove them (D-2994).
    pub(crate) pairs: FxHashMap<(DefId, DefId), Settled>,
    /// The functions of the interfaces whose package a clause hands on
    /// without the entries that check it (D-2999).
    handed: FxHashSet<DefId>,
}

/// Why the recursion of a function with a measure ends, as a definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ends {
    /// The measure shrinks at each call of the body as a closed term, for
    /// every argument in the precondition.
    Always,
    /// It shrinks because of what checks and contracts say, and nothing that
    /// the function runs fails: for every argument that a run can have.
    Runs,
}

/// The encoder of one function's obligations.
pub(crate) struct Encoder<'p> {
    program: &'p Program<'p>,
    facts_of: &'p Facts,
    sorts: Sorts<'p>,
    level: Level,
    decls: Vec<String>,
    facts: Vec<Fact>,
    pc: Vec<Cond>,
    pending: Vec<Pending>,
    fresh: u32,
    function: DefId,
    owner: String,
    inputs: Vec<Input>,
    assumed: BTreeSet<String>,
    unchecked: BTreeSet<String>,
    /// Whether the function about to be called is a local one that was passed
    /// although it has `requires` clauses: the rule that forbids it is
    /// reported, and its clauses are neither reported again nor assumed
    /// (D-2350, D-2958).
    barred: bool,
    logic: FxHashMap<String, Logic>,
    /// For a definition whose precondition has a quantifier, the definition
    /// where the precondition holds.
    inside: FxHashMap<String, String>,
    defining: Vec<(DefId, String)>,
    /// Inside a closed term: no constant is made, a binding is an SMT
    /// `let`, and no obligation is stated.
    def_depth: u32,
    lets: Vec<Vec<(String, String)>>,
    /// The measure of the proved function at its entry.
    measure: Measure,
    /// The measures of the local functions around the current point.
    local_measures: FxHashMap<LocalId, Measure>,
    /// The conditions being evaluated.
    within: Vec<Inside>,
    /// The condition of the function being evaluated, when there is one.
    clause: Option<Rc<Clause>>,
    /// What [`Stated::leans`] holds.
    leans: Leans,
    /// What became of the promises of the functions passed to calls.
    withheld: Withheld,
    /// What [`Stated::conditions`] holds.
    conditions: FxHashMap<Check, BTreeSet<Condition>>,
    /// What the closure or the named function being evaluated is called
    /// with, by the place it goes to (D-2546, D-2553).
    crossing: Option<Vec<Flow>>,
    /// How deep inside closures and local functions the encoder is.
    closure_depth: u32,
    /// The parameters of the closures and local functions around the
    /// current point, and the constants that say each was entered: what a
    /// counterexample inside one fixes besides the inputs (D-2852).
    args: Vec<String>,
    /// The check whose obligations are being stated.
    check: Option<Check>,
    /// The checks that the encoder reached.
    visited: FxHashSet<Check>,
    /// Whether every value that the body computes is needed: it is a
    /// condition's, or a definition's that a run shows to end (D-3000).
    total: bool,
    /// Whether the proved item is a function a test can call.
    testable: bool,
    /// The predicate of each type that every value meets.
    valid_preds: FxHashMap<Ty, Option<String>>,
    valid_stack: Vec<Ty>,
    /// The first type of [`Self::valid_stack`] that the predicate being
    /// written reads, and the predicates that wait for one (D-3033).
    valid_open: usize,
    valid_group: Vec<extra::Predicate>,
    /// The values that the patterns of one arm take apart as records: no
    /// condition says that they are of the language (D-3030).
    apart: Vec<(String, Ty)>,
    /// The body of std that is read in place of a call: what it states is
    /// the call's (D-2935).
    inlined: Option<Inlined>,
    /// The pair whose proof is stated, if it is one's (D-3046).
    proves: Option<PairProof>,
    laws: Laws,
    /// The expressions that `--mutate` compares.
    compares: Option<same::Compared<'p>>,
}

impl std::fmt::Debug for Encoder<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Encoder")
            .field("owner", &self.owner)
            .finish_non_exhaustive()
    }
}

impl Facts {
    /// The facts of `program` with the verified modules `verified`.
    #[must_use]
    /// `on_self` has the functions that the clauses of interfaces call on the
    /// types whose pairs the run proves.
    pub(crate) fn new(program: &Program<'_>, verified: &[ModuleId], on_self: &[DefId]) -> Self {
        let mut facts = Self {
            verified: verified.iter().copied().collect(),
            refined: flows::refined_targets(program),
            ..Self::default()
        };
        // The call graph of the program's functions, those outside the
        // verified modules included: two that call each other end no more than
        // one that calls itself (D-3057). A function that another names as a
        // value is called by whatever gets it.
        let mut nodes: Vec<DefId> = Vec::new();
        for (module, _) in program.input.modules().iter() {
            for f in program.module_fns(module) {
                nodes.push(f.def);
            }
        }
        let index: FxHashMap<DefId, usize> =
            nodes.iter().enumerate().map(|(i, &d)| (d, i)).collect();
        let edges: Vec<Vec<usize>> = nodes
            .iter()
            .map(|&def| {
                let mut out = Vec::new();
                if let Some(body) = program.fn_def(def).and_then(|f| f.body.as_ref()) {
                    for callee in body.exprs.iter().flat_map(|e| reached(&e.kind)) {
                        if let Some(&to) = index.get(&callee)
                            && !out.contains(&to)
                        {
                            out.push(to);
                        }
                    }
                }
                out
            })
            .collect();
        for group in components(&edges) {
            let at = facts.groups.len();
            let defs: Vec<DefId> = group
                .iter()
                .filter_map(|&i| nodes.get(i).copied())
                .collect();
            for &def in &defs {
                facts.group.insert(def, at);
            }
            facts.groups.push(defs);
        }
        for &def in &nodes {
            // A call of another function of the group may give the parts back
            // whole.
            if facts.is_alone(def)
                && let Some(body) = program.fn_def(def).and_then(|f| f.body.as_ref())
                && calls_itself(body, def)
                && structural(program, body, def)
            {
                facts.structural.insert(def);
            }
        }
        facts.handed = program.handed_on();
        facts.find_contracts(program, on_self);
        facts
    }

    /// Finds the functions that contracts call: from every clause and
    /// condition of the run, those of local functions included, through the
    /// bodies of all functions but std's (D-3002).
    ///
    /// Of `on_self` only those whose recursion may be proved to end count: the
    /// pair of another keeps its checks, without an error (D-2994).
    fn find_contracts(&mut self, program: &Program<'_>, on_self: &[DefId]) {
        let ends = |def: &DefId| {
            let body = program.fn_def(*def).and_then(|f| f.body.as_ref());
            let measured = body.is_some_and(|body| {
                matches!(
                    body.expr(body.value).map(|e| &e.kind),
                    Some(ExprKind::Contracted { contract, .. }) if contract.decreases.is_some()
                )
            });
            (!self.recursive(program, *def) || self.structural.contains(def) || measured)
                && body.is_none_or(|body| locals::all_end(program, body, true))
        };
        let mut work: Vec<DefId> = on_self.iter().copied().filter(ends).collect();
        for (module, _) in program.input.modules().iter() {
            let Some(bodies) = program.input.bodies(module) else {
                continue;
            };
            for f in &bodies.fns {
                let Some(body) = f.body.as_ref() else {
                    continue;
                };
                let roots: Vec<ExprId> = match &f.check_of {
                    Some(thir::CheckOf::Refinement(_) | thir::CheckOf::Invariant(_)) => {
                        vec![body.value]
                    }
                    Some(thir::CheckOf::Requires(_) | thir::CheckOf::Checked(_)) => Vec::new(),
                    // The clauses of an interface hold in its own checks. What
                    // a measure calls need not end: its promises are then no
                    // facts (D-3050).
                    Some(thir::CheckOf::Interface { .. }) | None => locals::clauses(body, false),
                };
                callees_under(body, &roots, &mut work);
            }
        }
        let mut seen: FxHashSet<DefId> = FxHashSet::default();
        while let Some(def) = work.pop() {
            let verified = self.verified.contains(&def.module);
            if !verified && program.is_std(def) || !seen.insert(def) {
                continue;
            }
            if verified {
                self.in_contracts.insert(def);
            }
            if let Some(body) = program.fn_def(def).and_then(|f| f.body.as_ref()) {
                callees_under(body, &[body.value], &mut work);
            }
        }
    }

    /// Whether no other function is in `def`'s recursion group.
    fn is_alone(&self, def: DefId) -> bool {
        let group = self.group.get(&def).and_then(|&g| self.groups.get(g));
        group.is_some_and(|group| group.len() == 1)
    }

    /// Whether `def`, a function that nothing proves, ends by the shape of its
    /// arguments, or has no recursion: neither of its own nor through other
    /// functions, nor in a local function (D-3057).
    pub(crate) fn ends_by_shape(&self, program: &Program<'_>, def: DefId) -> bool {
        (!self.recursive(program, def) || self.structural.contains(&def))
            && program
                .fn_def(def)
                .and_then(|f| f.body.as_ref())
                .is_some_and(|body| locals::all_end(program, body, false))
    }

    /// Whether `def` calls itself, directly or through its group.
    fn recursive(&self, program: &Program<'_>, def: DefId) -> bool {
        let Some(group) = self.group.get(&def).and_then(|&g| self.groups.get(g)) else {
            return false;
        };
        group.len() > 1
            || program
                .fn_def(def)
                .and_then(|f| f.body.as_ref())
                .is_some_and(|body| calls_itself(body, def))
    }

    /// The recursive functions of the verified modules that only a measure shows
    /// to end, and that no other function is recursive with: what [`Self::define`] is asked of.
    #[must_use]
    pub(crate) fn measured(&self, program: &Program<'_>) -> Vec<DefId> {
        let mut out: Vec<DefId> = self
            .groups
            .iter()
            .filter_map(|group| match group.as_slice() {
                [def] => Some(*def).filter(|def| self.is_verified(def.module)),
                _ => None,
            })
            .filter(|&def| {
                self.recursive(program, def) && !self.structural.contains(&def) && {
                    let contract = program.requires_of(def);
                    contract.is_some_and(|(_, c)| c.decreases.is_some())
                }
            })
            .collect();
        out.sort_unstable();
        out
    }

    /// Lets the logic read `def` as a definition from now on.
    pub(crate) fn define(&mut self, def: DefId, ends: Ends) {
        self.defined.insert(def, ends);
    }

    /// Whether every call that `def` makes in its recursion group is one that
    /// a proof compares: the recursion follows the shape of an argument, or
    /// there is none, or each function of the group has a measure.
    pub(crate) fn compares(&self, program: &Program<'_>, def: DefId) -> bool {
        !self.recursive(program, def)
            || self.structural.contains(&def)
            || program
                .requires_of(def)
                .is_some_and(|(_, c)| c.decreases.is_some())
    }

    /// Whether a contract, an invariant or the condition of a refined alias
    /// calls `def`, a function of a verified module, so that all that it
    /// needs to have a value is stated (D-3000).
    pub(crate) fn serves_contracts(&self, def: DefId) -> bool {
        self.in_contracts.contains(&def)
    }

    /// Whether `module` is verified.
    pub(crate) fn is_verified(&self, module: ModuleId) -> bool {
        self.verified.contains(&module)
    }

    /// Whether `def` is in `other`'s recursion group.
    fn same_group(&self, def: DefId, other: DefId) -> bool {
        match (self.group.get(&def), self.group.get(&other)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }
}

/// Whether `body`, the body of `def`, calls `def`, or passes it on.
fn calls_itself(body: &Body, def: DefId) -> bool {
    body.exprs.iter().any(|e| reached(&e.kind).contains(&def))
}

/// The function of std that a condition may call and that does not stop for
/// every function that it is given (D-1611, D-3058).
const RUNS_ON: &str = "std::function::fixpoint";

/// The most definitions of one function, each at other type arguments, that may
/// call each other before the innermost is left unknown.
const MAX_INSTANCES: usize = 8;

/// Whether `def`, a function of std, may give no value where its contract does
/// not say so: when its arithmetic may overflow, and no model says where, or
/// when it may run for ever.
pub(crate) fn may_panic_unsaid(program: &Program<'_>, def: DefId) -> bool {
    let path = program.path(def);
    path == RUNS_ON
        || super::std_models::model(&path).is_none() && models::may_overflow(program, def)
}

/// The functions that an expression gives a generic function or a conversion
/// to call as a type's own, and that an interpolation calls.
pub(crate) fn given_fns(kind: &ExprKind) -> Vec<DefId> {
    let mut out = package_fns(kind);
    out.extend(shown_fns(kind));
    out
}

/// The functions that an expression calls, or gives as a value or as a
/// type's own: the edges of the call graph (D-3006).
pub(crate) fn reached(kind: &ExprKind) -> Vec<DefId> {
    let mut out = given_fns(kind);
    out.extend(named(kind));
    out
}

/// The functions that an interpolation calls.
pub(crate) fn shown_fns(kind: &ExprKind) -> impl Iterator<Item = DefId> {
    shown_calls(kind).into_iter().map(|(def, _)| def)
}

/// The functions that an interpolation calls, each with the value it shows.
fn shown_calls(kind: &ExprKind) -> Vec<(DefId, ExprId)> {
    let ExprKind::Interpolate { parts } = kind else {
        return Vec::new();
    };
    parts
        .iter()
        .filter_map(|part| match part {
            InterpPart::Value {
                expr,
                show: Some(Callee::Fn { def, .. }),
                ..
            } => Some((*def, *expr)),
            InterpPart::Value { .. } | InterpPart::Text(_) => None,
        })
        .collect()
}

/// The functions in the packages that an expression hands on.
pub(crate) fn package_fns(kind: &ExprKind) -> Vec<DefId> {
    fn under(dict: &Dict, out: &mut Vec<DefId>) {
        match dict {
            Dict::Impl { fns, .. } => {
                for f in fns {
                    out.push(f.def);
                    f.dicts.iter().for_each(|d| under(d, out));
                }
            }
            Dict::Embedded { of, .. } => under(of, out),
            Dict::Tuple { elems, .. } => elems.iter().for_each(|d| under(d, out)),
            Dict::Param { .. } | Dict::Dyn { .. } => {}
        }
    }
    let mut out = Vec::new();
    for dict in thir::held_dicts(kind) {
        under(dict, &mut out);
    }
    out
}

/// The top-level function that an expression calls or gives as a value.
pub(crate) fn named(kind: &ExprKind) -> Option<DefId> {
    if let ExprKind::FnRef { def, .. } = kind {
        return Some(*def);
    }
    named_call(kind).map(|(def, _)| def)
}

/// The top-level function that an expression calls by name, and the
/// arguments: a call, or an operator that a function of its operand's type
/// gives (§5.4).
fn named_call(kind: &ExprKind) -> Option<(DefId, Vec<ExprId>)> {
    match kind {
        ExprKind::Call {
            callee: Callee::Fn { def, .. },
            args,
        } => Some((*def, args.to_vec())),
        ExprKind::Binary {
            lhs,
            rhs,
            imp: OpImpl::Call(Callee::Fn { def, .. }),
            ..
        } => Some((*def, vec![*lhs, *rhs])),
        ExprKind::Neg {
            operand,
            imp: OpImpl::Call(Callee::Fn { def, .. }),
        } => Some((*def, vec![*operand])),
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
        | ExprKind::Error
        | _ => None,
    }
}

/// The functions that evaluating `roots` calls or passes on, those that a
/// local function or a closure named there does included.
fn callees_under(body: &Body, roots: &[ExprId], out: &mut Vec<DefId>) {
    for id in evaluated(body, roots) {
        if let Some(expr) = body.expr(id) {
            out.extend(reached(&expr.kind));
        }
    }
}

/// Whether the recursion of `def`, whose body is `body`, ends by the shape
/// of its arguments (D-2351, D-2889): in some order of its parameters, each
/// self call passes the first ones as they are, then for the next a smaller
/// part of it ([`parts`]), of a list or of a constructor's fields. One
/// parameter that shrinks at every call is the usual case. Calls that shrink
/// different parameters and may grow the others can go on forever.
fn structural(program: &Program<'_>, body: &Body, def: DefId) -> bool {
    // What gets the function as a value may call it with anything.
    if body.exprs.iter().any(|e| {
        matches!(&e.kind, ExprKind::FnRef { def: of, .. } if *of == def)
            || package_fns(&e.kind).contains(&def)
    }) {
        return false;
    }
    let params: parts::Params = body
        .params
        .iter()
        .enumerate()
        .map(|(i, &l)| (l, i))
        .collect();
    let mut calls: Vec<Vec<ExprId>> = Vec::new();
    for expr in &body.exprs {
        let shown = shown_calls(&expr.kind);
        let shown = shown.into_iter().map(|(of, value)| (of, vec![value]));
        let made = named_call(&expr.kind).into_iter().chain(shown);
        calls.extend(made.filter(|(of, _)| *of == def).map(|(_, args)| args));
    }
    let calls = calls.iter().map(Vec::as_slice).collect();
    shrinks(program, body, &params, body.params.len(), calls)
}

/// Whether `calls`, the arguments of each self call of a function of `body`
/// with `count` parameters, of which `params` have a name, shrink them as
/// [`structural`] says.
fn shrinks(
    program: &Program<'_>,
    body: &Body,
    params: &parts::Params,
    count: usize,
    calls: Vec<&[ExprId]>,
) -> bool {
    let origins = parts::origins(program, body, params);
    // How each self call changes each parameter.
    let changes: Vec<Vec<Change>> = calls
        .into_iter()
        .map(|args| {
            args.iter()
                .enumerate()
                .map(|(i, &arg)| match parts::part(body, params, &origins, arg) {
                    Some((from, false)) if from == i => Change::Same,
                    Some((from, true)) if from == i => Change::Smaller,
                    Some(_) | None => Change::Any,
                })
                .collect()
        })
        .collect();
    !changes.is_empty() && lexicographic(changes, count)
}

/// How a self call changes a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Same,
    Smaller,
    Any,
}

/// Whether some order of the `params` parameters shrinks at each of `calls`:
/// a parameter that none of the calls grows and one shrinks comes first, and
/// the calls that shrink it are done.
fn lexicographic(mut calls: Vec<Vec<Change>>, params: usize) -> bool {
    while !calls.is_empty() {
        let next = (0..params).find(|&i| {
            let at = |call: &Vec<Change>| call.get(i).copied().unwrap_or(Change::Any);
            calls.iter().all(|c| at(c) != Change::Any)
                && calls.iter().any(|c| at(c) == Change::Smaller)
        });
        let Some(next) = next else {
            return false;
        };
        calls.retain(|call| call.get(next) != Some(&Change::Smaller));
    }
    true
}

/// Records the bindings of `pat`, a pattern over a part of parameter
/// `from`, that are strictly inside a constructor or a list.
fn smaller_bindings(pat: &Pat, from: usize, inside: bool, out: &mut Origins) {
    match &pat.kind {
        PatKind::Bind(local) => {
            if inside {
                out.insert(*local, from);
            }
        }
        PatKind::As { pat: inner, local } => {
            if inside {
                out.insert(*local, from);
            }
            smaller_bindings(inner, from, inside, out);
        }
        PatKind::Ctor { fields, .. } => {
            for (_, p) in fields {
                smaller_bindings(p, from, true, out);
            }
        }
        PatKind::List {
            prefix,
            rest,
            suffix,
        } => {
            for p in prefix.iter().chain(suffix.iter()) {
                smaller_bindings(p, from, true, out);
            }
            // The rest is smaller only when an element is taken off.
            if let Some(rest) = rest {
                let smaller = inside || !prefix.is_empty() || !suffix.is_empty();
                smaller_bindings(rest, from, smaller, out);
            }
        }
        PatKind::Tuple(pats) => {
            for p in pats {
                smaller_bindings(p, from, inside, out);
            }
        }
        // A name is one local in every alternative, and `[_, ..rest] | rest`
        // binds the whole in one of them.
        PatKind::Or(alternatives) => {
            let mut found: Option<Origins> = None;
            for p in alternatives {
                let mut one = Origins::default();
                smaller_bindings(p, from, inside, &mut one);
                found = Some(match found {
                    None => one,
                    Some(mut both) => {
                        both.retain(|local, _| one.contains_key(local));
                        both
                    }
                });
            }
            out.extend(found.unwrap_or_default());
        }
        // A pattern that binds nothing, and a kind added since.
        PatKind::Wild | PatKind::Lit(_) | _ => {}
    }
}

/// The strongly connected components of the graph `edges` (Tarjan).
fn components(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    struct Walk<'e> {
        edges: &'e [Vec<usize>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        next: usize,
        out: Vec<Vec<usize>>,
    }
    impl Walk<'_> {
        fn visit(&mut self, v: usize) {
            if let Some(slot) = self.index.get_mut(v) {
                *slot = Some(self.next);
            }
            if let Some(slot) = self.low.get_mut(v) {
                *slot = self.next;
            }
            self.next = self.next.saturating_add(1);
            self.stack.push(v);
            if let Some(slot) = self.on_stack.get_mut(v) {
                *slot = true;
            }
            let edges = self.edges.get(v).cloned().unwrap_or_default();
            for w in edges {
                match self.index.get(w).copied().flatten() {
                    None => {
                        self.visit(w);
                        let low_w = self.low.get(w).copied().unwrap_or(usize::MAX);
                        if let Some(low_v) = self.low.get_mut(v) {
                            *low_v = (*low_v).min(low_w);
                        }
                    }
                    Some(index_w) => {
                        if self.on_stack.get(w).copied().unwrap_or(false)
                            && let Some(low_v) = self.low.get_mut(v)
                        {
                            *low_v = (*low_v).min(index_w);
                        }
                    }
                }
            }
            if self.low.get(v) == self.index.get(v).copied().flatten().as_ref() {
                let mut group = Vec::new();
                while let Some(w) = self.stack.pop() {
                    if let Some(slot) = self.on_stack.get_mut(w) {
                        *slot = false;
                    }
                    group.push(w);
                    if w == v {
                        break;
                    }
                }
                self.out.push(group);
            }
        }
    }
    let n = edges.len();
    let mut walk = Walk {
        edges,
        index: vec![None; n],
        low: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        next: 0,
        out: Vec::new(),
    };
    for v in 0..n {
        if walk.index.get(v).copied().flatten().is_none() {
            walk.visit(v);
        }
    }
    walk.out
}

/// The definitions every query starts with: truncated division and the
/// remainder with the dividend's sign (§5.4.2, D-069, D-092).
const PRELUDE: &str = "(define-fun cheby.div ((a Int) (b Int)) Int \
(ite (= (>= a 0) (> b 0)) (div (abs a) (abs b)) (- (div (abs a) (abs b)))))
(define-fun cheby.rem ((a Int) (b Int)) Int (- a (* b (cheby.div a b))))
";

/// What the encoder states of one function or check.
#[derive(Debug)]
pub(crate) struct Stated {
    pub(crate) obligations: Vec<Obligation>,
    /// How a counterexample writes the values of the datatypes they use.
    pub(crate) views: FxHashMap<String, CtorView>,
    /// The checks that the encoder reached, with an obligation or plainly
    /// true (D-2880).
    pub(crate) visited: FxHashSet<Check>,
    /// The functions of std without a model that it calls, which the strict
    /// level assumes not to overflow (D-2544).
    pub(crate) unchecked: BTreeSet<String>,
    /// The conditions that each check evaluates besides those written in the
    /// body.
    pub(crate) conditions: FxHashMap<Check, BTreeSet<Condition>>,
    /// Whether the function was encoded: without it, the obligations say
    /// nothing of what its body does.
    pub(crate) encoded: bool,
    /// The verified items whose promises the queries take from the calls of a
    /// condition. Unless they are proved, the queries prove nothing (D-3050).
    pub(crate) leans: Leans,
    pub(crate) laws: Laws,
}

/// The obligations of the function or check `f` of a verified module. A
/// change to how they are stated that changes what a proof means raises
/// [`cheby_driver::proofs::ENCODING_VERSION`] (D-2558). `total` asks for all
/// that the function needs to give a value, which a condition always needs
/// (D-3000).
#[must_use]
pub(crate) fn obligations<'p>(
    program: &'p Program<'p>,
    facts: &'p Facts,
    level: Level,
    f: &'p thir::FnDef,
    total: bool,
) -> Stated {
    obligations_with(program, facts, level, f, total, |_| {})
}

/// As [`obligations`], of an encoder that `change` has changed.
fn obligations_with<'p>(
    program: &'p Program<'p>,
    facts: &'p Facts,
    level: Level,
    f: &'p thir::FnDef,
    total: bool,
    change: impl FnOnce(&mut Encoder<'p>),
) -> Stated {
    let mut encoder = Encoder::new(program, facts, level, f.def);
    change(&mut encoder);
    encoder.total = total || f.check_of.is_some() || facts.serves_contracts(f.def);
    encoder.testable = f.check_of.is_none() && program.short_name(f.def) != "main";
    let result = match &f.check_of {
        None => encoder.function_body(f),
        Some(thir::CheckOf::Refinement(_) | thir::CheckOf::Invariant(_)) => encoder.check_body(f),
        // An interface's checks are proved with the pairs of a type and the
        // interface (D-2994).
        Some(
            thir::CheckOf::Requires(_)
            | thir::CheckOf::Checked(_)
            | thir::CheckOf::Interface { .. },
        ) => Ok(()),
    };
    encoder.stated(result, f.span)
}

impl<'p> Encoder<'p> {
    /// An encoder of the function `of` that has stated nothing.
    fn new(program: &'p Program<'p>, facts: &'p Facts, level: Level, of: DefId) -> Self {
        Self {
            program,
            facts_of: facts,
            sorts: Sorts::new(program),
            level,
            decls: Vec::new(),
            facts: Vec::new(),
            pc: Vec::new(),
            pending: Vec::new(),
            fresh: 0,
            function: of,
            owner: program.path(of),
            inputs: Vec::new(),
            assumed: BTreeSet::new(),
            unchecked: BTreeSet::new(),
            logic: FxHashMap::default(),
            defining: Vec::new(),
            def_depth: 0,
            lets: Vec::new(),
            measure: Measure::Absent,
            local_measures: FxHashMap::default(),
            within: Vec::new(),
            clause: None,
            leans: Leans::default(),
            withheld: Withheld::Nothing,
            conditions: FxHashMap::default(),
            crossing: None,
            closure_depth: 0,
            args: Vec::new(),
            check: None,
            visited: FxHashSet::default(),
            total: false,
            testable: false,
            valid_preds: FxHashMap::default(),
            valid_stack: Vec::new(),
            valid_open: usize::MAX,
            valid_group: Vec::new(),
            apart: Vec::new(),
            inlined: None,
            proves: None,
            laws: Laws::new(),
            barred: false,
            inside: FxHashMap::default(),
            compares: None,
        }
    }

    /// What was stated of an item at `span` whose encoding gave `result`: one
    /// obligation that is not proved when it could not be encoded.
    fn stated(mut self, result: Result<(), Unsupported>, span: Span) -> Stated {
        let whole = result.is_ok();
        if let Err(why) = result {
            self.pending.clear();
            self.visited.clear();
            self.pending.push(Pending {
                kind: Kind::Assertion,
                check: None,
                message: format!("`{}` cannot be encoded for the solver", self.owner),
                label: why.0.clone(),
                span,
                goal: Err(why),
                pc: Vec::new(),
                facts: 0,
                decls: 0,
                in_closure: false,
                args: Vec::new(),
                inside: Vec::new(),
                unchecked: false,
                start: None,
            });
        }
        Stated {
            encoded: whole,
            ..self.finish()
        }
    }

    /// `query` with those of `facts` that nothing proves too, on a path where
    /// `known` holds, when there are any.
    fn promised<'f>(
        &self,
        query: &str,
        facts: impl Iterator<Item = &'f Fact>,
        known: &FxHashSet<&str>,
    ) -> Option<Promised> {
        let mut by = BTreeSet::new();
        let mut query = query.to_owned();
        for fact in facts {
            if let Some(clause) = &fact.promise {
                by.extend(clause.broken.iter().map(|&def| self.program.path(def)));
                let _ = writeln!(query, "(assert {})", fact.on(known));
            }
        }
        query.push_str("(check-sat)\n");
        (!by.is_empty()).then(|| Promised {
            query,
            by: by.into_iter().collect(),
        })
    }

    /// The queries of the pending obligations.
    fn finish(mut self) -> Stated {
        let sorts = self.sorts.declarations();
        let assumed: Vec<String> = self.assumed.iter().cloned().collect();
        let pending = std::mem::take(&mut self.pending);
        let mut out = Vec::with_capacity(pending.len());
        for p in pending {
            let mut confirm_query = None;
            let mut alone_query = None;
            let mut promised = None;
            let mut vacuity = None;
            let query = p.goal.map(|goal| {
                let mut text = vacuity::options();
                text.push_str(&sorts);
                for decl in self.decls.iter().take(p.decls) {
                    text.push_str(decl);
                    text.push('\n');
                }
                let mut confirm = text.clone();
                if let Some(start) = p.start {
                    text.push_str(vacuity::ASKS);
                    vacuity = Some(start.vacuity(&text, &self.facts, &p.pc));
                }
                if p.kind == Kind::Termination {
                    // What the closed term of the body knows too: a function
                    // with checks or contracts that can fail reaches the call
                    // in the logic all the same (D-2961).
                    let mut alone = text.clone();
                    let sure = || p.pc.iter().filter(|c| c.sure).map(|c| c.holds.as_str());
                    let known: FxHashSet<&str> = sure().collect();
                    for fact in self.facts.iter().take(p.facts).filter(|f| f.sure) {
                        let _ = writeln!(alone, "(assert {})", fact.on(&known));
                    }
                    for cond in sure() {
                        let _ = writeln!(alone, "(assert {cond})");
                    }
                    let _ = writeln!(alone, "(assert {})", not(&goal));
                    alone.push_str("(check-sat)\n");
                    alone_query = Some(alone);
                }
                // The query asserts the path of its obligation, so a fact
                // needs only the other conditions of its own path. Without
                // that, a precondition with a quantifier guards every fact
                // after it, and the solver reaches its limit.
                let known: FxHashSet<&str> = p.pc.iter().map(|c| c.holds.as_str()).collect();
                let facts = || self.facts.iter().take(p.facts);
                for fact in facts().filter(|f| f.promise.is_none()) {
                    let _ = writeln!(confirm, "(assert {})", fact.on(&FxHashSet::default()));
                    let _ = writeln!(text, "(assert {})", fact.on(&known));
                }
                for cond in &p.pc {
                    let _ = writeln!(text, "(assert {})", cond.holds);
                }
                let _ = writeln!(text, "(assert {})", not(&goal));
                promised = self.promised(&text, facts(), &known);
                text.push_str("(check-sat)\n");
                // The same facts, then that no run with the values of a
                // counterexample avoids the failure (D-2852).
                let path: Vec<String> = p.pc.iter().map(|c| c.holds.clone()).collect();
                let fails = and(&[and(&path), not(&goal)]);
                let _ = writeln!(confirm, "(assert {})", not(&fails));
                confirm_query = Some(confirm);
                let mut names: Vec<&str> = if p.in_closure {
                    Vec::new()
                } else {
                    self.inputs.iter().map(|i| i.smt.as_str()).collect()
                };
                names.extend(p.args.iter().map(String::as_str));
                if !names.is_empty() {
                    let _ = writeln!(text, "(get-value ({}))", names.join(" "));
                }
                text
            });
            out.push(Obligation {
                function: self.function,
                kind: p.kind,
                message: p.message,
                label: p.label,
                span: p.span,
                check: p.check,
                query,
                alone: alone_query,
                inside: p.inside,
                confirm: confirm_query,
                inputs: if p.in_closure {
                    Vec::new()
                } else {
                    self.inputs.clone()
                },
                assumed: assumed.clone(),
                testable: self.testable
                    && !p.in_closure
                    && !matches!(p.kind, Kind::Rule | Kind::Termination | Kind::Satisfiable),
                unchecked: p.unchecked,
                promised,
                vacuity,
            });
        }
        Stated {
            obligations: out,
            views: self.sorts.ctor_views(),
            visited: self.visited,
            unchecked: self.unchecked,
            conditions: self.conditions,
            encoded: true,
            leans: self.leans,
            laws: self.laws,
        }
    }

    /// The obligations of a top-level function.
    fn function_body(&mut self, f: &'p thir::FnDef) -> Result<(), Unsupported> {
        let Some(body) = f.body.as_ref() else {
            return Ok(());
        };
        let program = self.program;
        if let Some(sig) = program.fn_sig(f.def) {
            for (param, generic) in sig.generics.params.iter_enumerated() {
                self.sorts.name_param(param, program.text(generic.name));
            }
        }
        let mut frame = Frame::new(body);
        for &local in &body.params {
            let info = body
                .local(local)
                .ok_or_else(|| Unsupported("a parameter out of range".to_owned()))?;
            let name = program.text(info.name).to_owned();
            let c = self.constant(&name, info.ty)?;
            self.inputs.push(Input {
                name,
                smt: c.clone(),
                ty: info.ty,
                written: !self.holds_bytes(info.ty, &mut Vec::new()),
            });
            frame.env.insert(local, c);
            // What a parameter without a refined alias is written with, a
            // caller proves (D-2888).
            frame.flows.insert(local, Flow::Known(None));
        }
        let ty_of = |&local: &LocalId| body.local(local).map_or(Ty::ERROR, |info| info.ty);
        let tys: Vec<Ty> = body.params.iter().map(ty_of).collect();
        let value = frame.expr(body.value)?;
        let decreases = if let ExprKind::Contracted { contract, .. } = &value.kind {
            contract.decreases
        } else {
            None
        };
        if self.facts_of.recursive(program, f.def)
            && decreases.is_none()
            && self.facts_of.in_contracts.contains(&f.def)
            && !self.facts_of.structural.contains(&f.def)
        {
            self.rule(
                f.span,
                format!(
                    "`{}` is called in a contract, so it must terminate, and its recursion \
                     needs a `decreases` clause",
                    program.short_name(f.def)
                ),
                "a recursive function without a measure".to_owned(),
            );
        }
        let ExprKind::Contracted {
            body: inner,
            contract,
        } = &value.kind
        else {
            let name = program.short_name(f.def);
            let vacuity = self.arguments_exist(name, None, &tys, None, f.span);
            if let Some(result) = self.expr(&mut frame, body.value)? {
                self.compare_results(&frame, body.value, &result)?;
                let flow = self.flow(&frame, body.value);
                self.cross_one(&frame, body.value, &flow, None, &Flow::Known(None));
            }
            self.covered(vacuity);
            return Ok(());
        };
        let mut params = Vec::with_capacity(body.params.len());
        for (i, &local) in body.params.iter().enumerate() {
            if let Some(shape) = param_shape(contract, i) {
                frame.flows.insert(local, Flow::Known(Some(shape)));
            }
            let value = frame.env.get(&local).cloned().unwrap_or_default();
            params.push((value, ty_of(&local)));
        }
        self.enter_contract(&mut frame, &params, contract, None)?;
        let name = program.short_name(f.def);
        let vacuity = self.arguments_exist(name, Some(contract), &tys, None, f.span);
        let result = self.expr(&mut frame, *inner)?;
        if let Some(result) = result {
            self.compare_results(&frame, *inner, &result)?;
            self.returned(&frame, *inner, contract);
            self.leave_contract(&mut frame, body.value, contract, &result, body.ret)?;
        }
        self.covered(vacuity);
        Ok(())
    }

    /// Assumes the refined aliases of the parameters and the `requires`
    /// clauses of `contract`, which every caller proves, and evaluates the
    /// measure: what a function's or a local function's body starts from.
    /// `params` has the value of every parameter, with a name or without, so
    /// that each alias is of its own parameter (D-3003).
    fn enter_contract(
        &mut self,
        frame: &mut Frame<'p>,
        params: &[(String, Ty)],
        contract: &'p Contract,
        local: Option<LocalId>,
    ) -> Result<(), Unsupported> {
        if contract.decreases.is_some() {
            self.set_measure(
                local,
                Measure::Missing("a clause before the measure calls its own function"),
            );
        }
        for (refined, (value, ty)) in contract.params.iter().zip(params) {
            let Some(refined) = refined else {
                continue;
            };
            if let Ok(holds) = self.holds(&refined.shape, value, *ty, &frame.subst) {
                self.enter(holds);
            }
        }
        for clause in &contract.requires {
            // A clause's own panics are obligations of the function: a
            // clause is evaluated at every call (D-2575).
            if let Some(cond) = self.condition(frame, clause.cond, Inside::Requires(local))? {
                self.enter(cond);
            }
        }
        if let Some(measure) = contract.decreases {
            let terms = self.measure_terms(frame, measure).map_or(
                Measure::Missing("the prover cannot state the measure"),
                Measure::Known,
            );
            self.set_measure(local, terms);
        }
        Ok(())
    }

    /// The value of the condition `cond`, whose evaluation is a part of
    /// `inside`: what is not proved of it leaves that not proved (D-2963).
    fn condition(
        &mut self,
        frame: &mut Frame<'p>,
        cond: ExprId,
        inside: Inside,
    ) -> Result<Option<String>, Unsupported> {
        let depth = self.within.len();
        self.within.push(inside);
        // An `assert` is a part of its body: the calls in it check what those
        // beside it do, and no build leaves it out.
        let value = if matches!(inside, Inside::Check(Check::Assert { .. })) {
            self.expr(frame, cond)
        } else {
            self.in_clause(frame, cond, false)
        };
        self.within.truncate(depth);
        value
    }

    /// The value of `cond`, a condition of the proved item or, with `measure`,
    /// its measure. The item's check may run inside another one, where the
    /// calls of `cond` check nothing (D-2575), and nothing evaluates a measure
    /// at all. So what those calls promise is a fact only when it is proved,
    /// and with it what every function that they reach promises (D-3050).
    fn in_clause(
        &mut self,
        frame: &mut Frame<'p>,
        cond: ExprId,
        measure: bool,
    ) -> Result<Option<String>, Unsupported> {
        let mut walk = Walk::new(self.program, self.facts_of, self.level);
        let on_self = frame.of_self.as_ref().and_then(|of| of.fns());
        walk.clause(self.function, frame.body, cond, on_self);
        let clause = Clause {
            leans: walk.leans(),
            broken: walk.broken,
            measure,
        };
        let around = self.clause.replace(Rc::new(clause));
        let value = self.expr(frame, cond);
        self.clause = around;
        value
    }

    /// Records the measure of the proved function, or of a local one.
    fn set_measure(&mut self, local: Option<LocalId>, measure: Measure) {
        match local {
            None => self.measure = measure,
            Some(local) => {
                self.local_measures.insert(local, measure);
            }
        }
    }

    /// Takes away the measures around a closure or a local function, which
    /// may run at any time, so no measure of a call around it says that a
    /// call in it is a smaller one. Returns what puts them back.
    fn hide_measures(&mut self) -> (Measure, FxHashMap<LocalId, Measure>) {
        const WHY: &str = "the call is in a function value or a local function, \
                           which may run at any time";
        let hidden = |measure: &Measure| match measure {
            Measure::Absent => Measure::Absent,
            Measure::Known(_) | Measure::Missing(_) => Measure::Missing(WHY),
        };
        let locals = self
            .local_measures
            .iter()
            .map(|(&local, measure)| (local, hidden(measure)))
            .collect();
        let measure = hidden(&self.measure);
        (
            std::mem::replace(&mut self.measure, measure),
            std::mem::replace(&mut self.local_measures, locals),
        )
    }

    /// Proves that the function values in the result `id` of a body accept
    /// what its written type allows.
    fn returned(&mut self, frame: &Frame<'p>, id: ExprId, contract: &Contract) {
        let flow = self.flow(frame, id);
        let place = contract.ret.as_ref().map(|r| r.shape.clone());
        self.cross_one(frame, id, &flow, None, &Flow::Known(place));
    }

    /// Proves the refined alias of the return type and the `ensures` clauses
    /// of `contract`, the contract of the expression `at`, of `result`, the
    /// value of a body of type `ret`.
    fn leave_contract(
        &mut self,
        frame: &mut Frame<'p>,
        at: ExprId,
        contract: &'p Contract,
        result: &str,
        ret: Ty,
    ) -> Result<(), Unsupported> {
        let ret = subst(self.program, ret, &frame.subst);
        if let Some(refined) = &contract.ret
            && refined.shape.checks_value()
        {
            self.at(Check::Ensures { at, clause: 0 });
            let goal = self.holds(&refined.shape, result, ret, &frame.subst);
            let text = self.refine_text(&refined.shape);
            self.obligation(
                Kind::Postcondition,
                goal.clone(),
                refined.span,
                format!("a postcondition of `{}` may fail: {text}", self.short()),
                "the result may not meet this type".to_owned(),
            );
            if let Ok(goal) = goal {
                self.assume(goal);
            }
        }
        for (number, clause) in (1_u32..).zip(&contract.ensures) {
            let save = self.lets_scope();
            self.bind_pat(frame, &clause.pat, result, ret)?;
            let check = Check::Ensures { at, clause: number };
            let cond = self.condition(frame, clause.cond, Inside::Check(check))?;
            self.end_lets_scope(save);
            let Some(cond) = cond else {
                continue;
            };
            let span = frame.expr(clause.cond)?.span;
            let text = self.program.source(span);
            self.at(check);
            self.obligation(
                Kind::Postcondition,
                Ok(cond.clone()),
                span,
                format!("a postcondition of `{}` may fail: `{text}`", self.short()),
                "this may not hold of the result".to_owned(),
            );
            self.assume(cond);
        }
        Ok(())
    }

    /// The obligations of the check of a refined alias's condition or of a
    /// type's invariant: that evaluating the condition reaches no panic
    /// (D-2575).
    fn check_body(&mut self, f: &'p thir::FnDef) -> Result<(), Unsupported> {
        let Some(body) = f.body.as_ref() else {
            return Ok(());
        };
        let mut frame = Frame::new(body);
        let mut value = String::new();
        let mut value_ty = Ty::ERROR;
        for &local in &body.params {
            let ty = body.local(local).map_or(Ty::ERROR, |i| i.ty);
            // The value is not assumed valid: its own check is what makes
            // it so.
            let sort = self.sorts.sort(ty)?;
            let c = sym("value");
            self.decls.push(format!("(declare-const {c} {sort})"));
            frame.env.insert(local, c.clone());
            self.of_language(&c, ty);
            value = c;
            value_ty = ty;
        }
        let ExprKind::Contracted { contract, .. } = &frame.expr(body.value)?.kind else {
            return Ok(());
        };
        // A construction checks its fields' refined aliases before the
        // invariant (D-2555), and an alias checks its definition's first
        // (D-2527): the condition may rely on them.
        for field in &contract.fields {
            let Ok(ctor) = self.sorts.ctor(value_ty, field.ctor) else {
                continue;
            };
            let Some(sel) = usize::try_from(field.index)
                .ok()
                .and_then(|i| ctor.fields.get(i))
            else {
                continue;
            };
            let part = app(&sel.selector, &[value.clone()]);
            if let Ok(holds) = self.holds(&field.refined.shape, &part, sel.ty, &[]) {
                let tester = self.tester(value_ty, field.ctor, &value)?;
                self.assume(implies(&tester, &holds));
            }
        }
        if let Some(thir::CheckOf::Refinement(alias)) = &f.check_of
            && let Some(ItemSig::Alias(def)) = self.program.item(*alias).map(|i| &i.sig)
            && let Some(shape) = &def.shape
            && let Ok(holds) = self.holds(shape, &value, value_ty, &[])
        {
            self.assume(holds);
        }
        let mut holds = Vec::new();
        for clause in &contract.ensures {
            self.bind_pat(&mut frame, &clause.pat, &value, value_ty)?;
            holds.extend(self.in_clause(&mut frame, clause.cond, false)?);
        }
        for cond in holds {
            self.assume(cond);
        }
        self.value_exists(f, contract);
        Ok(())
    }

    /// The proved function's name alone.
    fn short(&self) -> &'static str {
        self.program.short_name(self.function)
    }

    /// Makes `check` the check that the next obligations of its word belong
    /// to: the encoder reached it, so it is proved when they are, even when
    /// they are plainly true (D-2880).
    fn at(&mut self, check: Check) {
        // The checks of a std body are not those of the proved function.
        if self.def_depth == 0 && self.inlined.is_none() {
            self.visited.insert(check);
            self.check = Some(check);
        }
    }

    /// Records that the check whose obligations are being stated evaluates
    /// `condition`.
    fn rely(&mut self, condition: Condition) {
        if let Some(check) = self.check {
            self.conditions.entry(check).or_default().insert(condition);
        }
    }

    /// States an obligation under the current path. Nothing is stated
    /// inside a closed term.
    fn obligation(
        &mut self,
        kind: Kind,
        goal: Result<String, Unsupported>,
        span: Span,
        message: String,
        label: String,
    ) {
        if self.def_depth > 0 {
            return;
        }
        if matches!(&goal, Ok(goal) if goal == "true") {
            return;
        }
        // What a body of std states is reported where it is called.
        let (span, label) = match &self.inlined {
            Some(inlined) => (inlined.span, format!("{label}, in `{}`", inlined.name)),
            None => (span, label),
        };
        self.pending.push(Pending {
            kind,
            check: self.check.filter(|c| c.word() == kind.word()),
            message,
            label,
            span,
            goal,
            pc: self.pc.clone(),
            facts: self.facts.len(),
            decls: self.decls.len(),
            in_closure: self.closure_depth > 0,
            args: self.args.clone(),
            inside: self.within.clone(),
            unchecked: self.clause.as_ref().is_some_and(|clause| {
                clause.measure || {
                    // What only a contract, an invariant or a refined alias
                    // checks. The other panics come at every depth.
                    matches!(
                        kind,
                        Kind::Precondition
                            | Kind::Postcondition
                            | Kind::Invariant
                            | Kind::Assertion
                    )
                }
            }),
            start: None,
        });
    }

    /// A rule of verified modules that the code breaks: an error, never
    /// proved.
    fn rule(&mut self, span: Span, message: String, label: String) {
        if self.def_depth > 0 {
            return;
        }
        self.pending.push(Pending {
            kind: Kind::Rule,
            check: None,
            message,
            label,
            span,
            goal: Ok("false".to_owned()),
            pc: Vec::new(),
            facts: 0,
            decls: 0,
            in_closure: true,
            args: Vec::new(),
            inside: self.within.clone(),
            unchecked: false,
            start: None,
        });
    }

    /// A fresh constant of `ty`'s sort, named after `hint`.
    fn constant(&mut self, hint: &str, ty: Ty) -> Result<String, Unsupported> {
        let sort = self.sorts.sort(ty)?;
        self.fresh = self.fresh.saturating_add(1);
        let name = sym(&format!("{hint}!{}", self.fresh));
        self.decls.push(format!("(declare-const {name} {sort})"));
        self.valid(&name, ty);
        Ok(name)
    }

    /// Assumes that `term`, a value of `ty` that the current path has, is in
    /// its type's range: a sized integer always, and `Int` at the strict
    /// level. On another path there may be no such value, as a type whose
    /// invariant nothing meets has none (D-2960). A type without an invariant
    /// always has one, so that a constant of it is such a value everywhere.
    fn valid(&mut self, term: &str, ty: Ty) {
        self.of_language(term, ty);
        if let Some(pred) = self.valid_pred(ty) {
            let valid = app(&pred, &[term.to_owned()]);
            if self.def_depth == 0 && self.plainly_valid(ty, &mut Vec::new()) {
                self.facts.push(Fact {
                    path: Vec::new(),
                    holds: valid,
                    sure: false,
                    promise: None,
                    kept: false,
                });
            } else {
                self.meets_type(&valid, ty);
            }
        }
    }

    /// Whether [`Self::valid_pred`] says all there is to say of `ty`, without
    /// a function that a condition calls: a range of integers, inside types
    /// that are not recursive.
    pub(super) fn plainly_valid(&mut self, ty: Ty, around: &mut Vec<Ty>) -> bool {
        if !self.needs_valid(ty, &mut Vec::new()) {
            return true;
        }
        if around.contains(&ty) {
            return false;
        }
        around.push(ty);
        let plain = match self.sorts.kind(ty) {
            Ok(SortKind::Seq(elem)) => self.plainly_valid(elem, around),
            Ok(SortKind::Adt(ctors)) => {
                ctors
                    .iter()
                    .all(|c| c.def.is_none_or(|d| self.program.ctor_check(d).is_none()))
                    && ctors
                        .iter()
                        .flat_map(|c| c.fields.iter().map(|f| f.ty))
                        .collect::<Vec<_>>()
                        .into_iter()
                        .all(|field| self.plainly_valid(field, around))
            }
            Ok(
                SortKind::Int { .. }
                | SortKind::Bool
                | SortKind::Str
                | SortKind::Float { .. }
                | SortKind::Opaque,
            ) => true,
            Err(_) => false,
        };
        around.pop();
        plain
    }

    /// The predicate that every value of `ty` meets: its integers are in
    /// their types' ranges, and its user types' values meet their
    /// invariants and refined fields, which every construction checks
    /// (D-2335, D-2555). `None` when it says nothing.
    fn valid_pred(&mut self, ty: Ty) -> Option<String> {
        if let Some(found) = self.valid_preds.get(&ty).cloned() {
            self.valid_reads(found.as_deref());
            return found;
        }
        let display = self.sorts.display(ty);
        let name = sym(&format!("valid {display}"));
        if let Some(at) = self.valid_stack.iter().position(|&t| t == ty) {
            self.valid_open = self.valid_open.min(at);
            return Some(name);
        }
        if !self.needs_valid(ty, &mut Vec::new()) {
            self.valid_preds.insert(ty, None);
            return None;
        }
        let sort = self.sorts.sort(ty).ok()?;
        let x = sym(&format!("valid {display}.x"));
        let depth = self.valid_stack.len();
        let around = std::mem::replace(&mut self.valid_open, usize::MAX);
        self.valid_stack.push(ty);
        let body = self.valid_body(ty, &x);
        self.valid_stack.pop();
        let open = std::mem::replace(&mut self.valid_open, around);
        let found = self.valid_define(name, format!("(({x} {sort}))"), body, depth, open);
        self.valid_preds.insert(ty, found.clone());
        found
    }

    /// The body of `ty`'s predicate over `x`.
    fn valid_body(&mut self, ty: Ty, x: &str) -> Option<String> {
        match self.sorts.kind(ty).ok()? {
            SortKind::Int { .. } => {
                let (lo, hi) = self.range(ty)?;
                Some(and(&[
                    format!("(<= {} {x})", smt::int(lo)),
                    format!("(<= {x} {})", smt::int(hi)),
                ]))
            }
            SortKind::Seq(elem) => {
                let pred = self.valid_pred(elem)?;
                Some(format!(
                    "(forall ((i Int)) (=> (and (<= 0 i) (< i (seq.len {x}))) ({pred} (seq.nth {x} i))))"
                ))
            }
            SortKind::Adt(ctors) => {
                let program = self.program;
                let args = type_args(program, ty);
                let mut parts = Vec::new();
                let mut invariant = None;
                for ctor in &ctors {
                    let mut inside = Vec::new();
                    for field in &ctor.fields {
                        if let Some(pred) = self.valid_pred(field.ty) {
                            inside.push(format!("({pred} ({} {x}))", field.selector));
                        }
                    }
                    if let Some(def) = ctor.def
                        && let Some((check, contract)) = program.ctor_check(def)
                    {
                        for refined in contract.fields.iter().filter(|f| f.ctor == def) {
                            let Some(field) = usize::try_from(refined.index)
                                .ok()
                                .and_then(|i| ctor.fields.get(i))
                            else {
                                continue;
                            };
                            let part = app(&field.selector, &[x.to_owned()]);
                            if let Ok(holds) =
                                self.holds(&refined.refined.shape, &part, field.ty, &args)
                            {
                                inside.push(holds);
                            }
                        }
                        if invariant.is_none()
                            && let Some(clause) = contract.ensures.first()
                        {
                            invariant = self
                                .clause(
                                    check,
                                    &[x.to_owned()],
                                    &args,
                                    Some((&clause.pat, x, ty)),
                                    clause.cond,
                                )
                                .ok();
                        }
                    }
                    if !inside.is_empty() {
                        let test = if ctors.len() == 1 {
                            "true".to_owned()
                        } else {
                            format!("((_ is {}) {x})", ctor.smt)
                        };
                        parts.push(implies(&test, &and(&inside)));
                    }
                }
                parts.extend(invariant);
                Some(and(&parts))
            }
            SortKind::Bool | SortKind::Str | SortKind::Float { .. } | SortKind::Opaque => None,
        }
    }

    /// Whether a value of `ty` holds an integer with a range, or a value of
    /// a user type with an invariant or a refined field.
    fn needs_valid(&mut self, ty: Ty, seen: &mut Vec<Ty>) -> bool {
        if seen.contains(&ty) {
            return false;
        }
        seen.push(ty);
        match self.sorts.kind(ty) {
            Ok(SortKind::Int { .. }) => self.range(ty).is_some(),
            Ok(SortKind::Seq(elem)) => self.needs_valid(elem, seen),
            Ok(SortKind::Adt(ctors)) => {
                ctors
                    .iter()
                    .any(|c| c.def.is_some_and(|d| self.program.ctor_check(d).is_some()))
                    || ctors
                        .iter()
                        .flat_map(|c| c.fields.iter().map(|f| f.ty))
                        .collect::<Vec<_>>()
                        .into_iter()
                        .any(|t| self.needs_valid(t, seen))
            }
            Ok(SortKind::Bool | SortKind::Str | SortKind::Float { .. } | SortKind::Opaque)
            | Err(_) => false,
        }
    }

    /// The range that values of the integer type `ty` have.
    fn range(&mut self, ty: Ty) -> Option<(i128, i128)> {
        let SortKind::Int { bounds, .. } = self.sorts.kind(ty).ok()? else {
            return None;
        };
        bounds.or_else(|| match self.level {
            Level::First => None,
            Level::Strict(Target::Native) => Some((i128::from(i64::MIN), i128::from(i64::MAX))),
            Level::Strict(Target::Js) => {
                let max = (1_i128 << 53).saturating_sub(1);
                Some((max.saturating_neg(), max))
            }
        })
    }

    /// A fresh constant, or a fresh name of a closed term's `let`, bound to
    /// `term`.
    fn bind(&mut self, hint: &str, ty: Ty, term: String) -> Result<String, Unsupported> {
        if self.def_depth > 0 {
            self.fresh = self.fresh.saturating_add(1);
            let name = sym(&format!("{hint}!{}", self.fresh));
            if let Some(scope) = self.lets.last_mut() {
                scope.push((name.clone(), term));
                return Ok(name);
            }
            return Ok(term);
        }
        let sort = self.sorts.sort(ty)?;
        self.fresh = self.fresh.saturating_add(1);
        let name = sym(&format!("{hint}!{}", self.fresh));
        self.decls.push(format!("(declare-const {name} {sort})"));
        self.facts.push(Fact::always(eq(&name, &term)));
        Ok(name)
    }

    /// Opens a scope of a closed term's bindings; returns what
    /// [`Self::end_lets_scope`] takes.
    fn lets_scope(&mut self) -> usize {
        if self.def_depth > 0 {
            self.lets.push(Vec::new());
        }
        self.lets.len()
    }

    /// Closes the scope that [`Self::lets_scope`] opened and returns its
    /// bindings.
    fn end_lets_scope(&mut self, depth: usize) -> Vec<(String, String)> {
        if self.def_depth > 0 {
            return self.close_lets(depth);
        }
        Vec::new()
    }

    /// The bindings of the scope `depth`, closed with the scopes that a term
    /// left open inside it when it could not be stated.
    fn close_lets(&mut self, depth: usize) -> Vec<(String, String)> {
        self.lets.truncate(depth);
        if self.lets.len() == depth {
            self.lets.pop().unwrap_or_default()
        } else {
            Vec::new()
        }
    }

    /// `term` under the bindings `lets`.
    fn wrap(lets: &[(String, String)], term: String) -> String {
        lets.iter().rev().fold(term, |inner, (name, value)| {
            format!("(let (({name} {value})) {inner})")
        })
    }

    /// A value of `ty` about which nothing is known: a fresh constant. A
    /// closed term has none, since it stands for one value wherever its
    /// arguments are the same, and two unknown values must not be equal
    /// (D-2887): `what` is why it cannot be stated.
    fn unknown(&mut self, what: &str, ty: Ty) -> Result<String, Unsupported> {
        if self.def_depth == 0 {
            return self.constant(what, ty);
        }
        Err(Unsupported(format!(
            "the prover does not model this part of a contract: `{what}`"
        )))
    }

    /// Adds `fact`, which holds on the current path because a check or a
    /// contract says so. Nothing inside a closed term.
    fn fact(&mut self, fact: &str) {
        self.add_fact(fact, false);
    }

    /// Adds `fact`, that a value of `ty` that a call returned, or that an
    /// expression made, meets its type. That its integers are in range holds
    /// everywhere, while the construction of a value of a type with an
    /// invariant or a refined field is checked, or not (D-3050).
    fn meets_type(&mut self, fact: &str, ty: Ty) {
        if self.is_built_checked(ty, &mut Vec::new()) {
            self.promise(fact);
        } else {
            self.fact(fact);
        }
    }

    /// Adds `fact`, which holds because a call keeps its contract. In a
    /// condition of the proved item that is so only when it is proved
    /// (D-3050).
    fn promise(&mut self, fact: &str) {
        if self.def_depth > 0 {
            return;
        }
        self.fact(fact);
        let Some(fact) = self.facts.last_mut() else {
            return;
        };
        fact.kept = true;
        if let Some(clause) = self.clause.clone() {
            if clause.broken.is_empty() {
                self.leans.extend(&clause.leans);
            } else {
                fact.promise = Some(clause);
            }
        }
    }

    /// Whether a value of `ty` holds one of a type whose constructions are
    /// checked.
    fn is_built_checked(&mut self, ty: Ty, seen: &mut Vec<Ty>) -> bool {
        if seen.contains(&ty) {
            return false;
        }
        seen.push(ty);
        match self.sorts.kind(ty) {
            Ok(SortKind::Seq(elem)) => self.is_built_checked(elem, seen),
            Ok(SortKind::Adt(ctors)) => {
                ctors
                    .iter()
                    .any(|c| c.def.is_some_and(|d| self.program.ctor_check(d).is_some()))
                    || ctors
                        .iter()
                        .flat_map(|c| c.fields.iter().map(|f| f.ty))
                        .collect::<Vec<_>>()
                        .into_iter()
                        .any(|field| self.is_built_checked(field, seen))
            }
            Ok(
                SortKind::Int { .. }
                | SortKind::Bool
                | SortKind::Str
                | SortKind::Float { .. }
                | SortKind::Opaque,
            )
            | Err(_) => false,
        }
    }

    /// Adds `fact`, which holds on the current path by what the terms in it
    /// mean.
    fn truth(&mut self, fact: &str) {
        self.add_fact(fact, true);
    }

    fn add_fact(&mut self, fact: &str, sure: bool) {
        if self.def_depth == 0 {
            self.facts.push(Fact {
                path: self.pc.iter().map(|c| c.holds.clone()).collect(),
                holds: fact.to_owned(),
                sure,
                promise: None,
                kept: false,
            });
        }
    }

    /// Adds `holds` to the current path: what holds after a check, whether
    /// it is proved or made by the build. Nothing inside a closed term.
    fn assume(&mut self, holds: String) {
        if self.def_depth == 0 {
            self.pc.push(Cond { holds, sure: false });
        }
    }

    /// Adds `holds` to the current path: the condition of a branch that is
    /// taken, which a closed term has too. Nothing inside a closed term.
    fn enter(&mut self, holds: String) {
        if self.def_depth == 0 {
            self.pc.push(Cond { holds, sure: true });
        }
    }
}

impl<'p> Encoder<'p> {
    /// The type of `id` with the frame's type arguments in place.
    fn ty_of(&self, frame: &Frame<'p>, id: ExprId) -> Result<Ty, Unsupported> {
        Ok(subst(self.program, frame.expr(id)?.ty, &frame.subst))
    }

    /// The value of the expression `id`, `None` when it never produces one.
    /// A construct the encoding lacks gives an unknown value.
    fn expr(&mut self, frame: &mut Frame<'p>, id: ExprId) -> Result<Option<String>, Unsupported> {
        if let Some(found) = self.compared(frame, id) {
            return found;
        }
        let expr = frame.expr(id)?;
        let ty = subst(self.program, expr.ty, &frame.subst);
        let span = expr.span;
        self.held_packages(&expr.kind, span);
        if ty == Ty::NEVER {
            // Its parts may still hold obligations, and the path ends.
            if let ExprKind::Panic { kind, message } = &expr.kind {
                return self.panic(frame, *kind, *message, span);
            }
            self.expr_kind(frame, id, ty, span)?;
            return Ok(None);
        }
        self.expr_kind(frame, id, ty, span)
    }

    #[expect(clippy::too_many_lines, reason = "one arm per kind of expression")]
    fn expr_kind(
        &mut self,
        frame: &mut Frame<'p>,
        id: ExprId,
        ty: Ty,
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        let expr = frame.expr(id)?;
        for def in package_fns(&expr.kind) {
            self.handed(def, span);
        }
        match &expr.kind {
            ExprKind::Lit(lit) => self.literal(lit, ty).map(Some),
            ExprKind::Local(local) | ExprKind::SelfRef { local } => {
                if let Some(local_fn) = frame.local_fns.get(local) {
                    let name = frame
                        .body
                        .local(*local)
                        .map_or("?", |l| self.program.text(l.name));
                    self.contract_value(name, local_fn.contract, span);
                    let measure = self.local_measures.get(local);
                    if measure.is_some_and(|m| !matches!(m, Measure::Absent)) {
                        self.given_away(name, span);
                    }
                }
                self.local(frame, *local, ty).map(Some)
            }
            ExprKind::Ctor { ctor, .. } => {
                let value = self.ctor_value(ty, *ctor, &[])?;
                self.at(Check::Construction(id));
                self.construction(*ctor, ty, &value, &[], span)?;
                Ok(Some(value))
            }
            ExprKind::Call { callee, args } => self.call(frame, id, callee, args, ty, span),
            ExprKind::Block { stmts, tail } => self.block(frame, id, stmts, *tail),
            ExprKind::FnRef { def, ty_args, .. } => {
                self.handed(*def, span);
                let given: Vec<Ty> = ty_args
                    .iter()
                    .map(|&t| subst(self.program, t, &frame.subst))
                    .collect();
                self.compares(*def, &given, span);
                self.fn_value(frame, *def, ty_args, ty, span)?;
                self.unknown("fn", ty).map(Some)
            }
            ExprKind::ConstRef { def } => self.constant_ref(*def, ty).map(Some),
            ExprKind::Closure { params, body } => {
                let crossing = self.crossing.take();
                self.closure(frame, id, params, *body, crossing.as_deref())?;
                self.unknown("closure", ty).map(Some)
            }
            ExprKind::LocalFn {
                local,
                params,
                body,
            } => {
                self.local_ends(frame, *local, params, *body, span);
                self.local_fn(frame, *local, params, *body)?;
                self.nil().map(Some)
            }
            ExprKind::Case { subjects, arms, .. } => self.case(frame, subjects, arms, ty),
            ExprKind::Field {
                base,
                index_per_ctor,
                ..
            } => {
                let Some(value) = self.expr(frame, *base)? else {
                    return Ok(None);
                };
                let base_ty = self.ty_of(frame, *base)?;
                self.field(base_ty, &value, index_per_ctor).map(Some)
            }
            ExprKind::Record { ctor, fields, .. } => {
                // The fields in the order of the type, and their places in
                // it, which the values are evaluated in the written order of.
                let mut sorted = fields.to_vec();
                sorted.sort_by_key(|&(index, _)| index);
                let args: Vec<ExprId> = sorted.iter().map(|&(_, e)| e).collect();
                let order: Vec<usize> = fields
                    .iter()
                    .filter_map(|(_, e)| args.iter().position(|a| a == e))
                    .collect();
                let declared = field_tys(self.program, *ctor);
                let shapes = flows::field_shapes(self.program, *ctor);
                let ty_args = type_args(self.program, ty);
                let crossing = Crossing {
                    declared: &declared,
                    shapes: &shapes,
                    ty_args: &ty_args,
                    to: type_of(self.program, ty),
                };
                let Some(values) = self.arguments(frame, &args, &order, &crossing)? else {
                    return Ok(None);
                };
                let values: Vec<String> = values.into_iter().map(|(v, _)| v).collect();
                let value = self.ctor_value(ty, *ctor, &values)?;
                self.at(Check::Construction(id));
                self.construction(*ctor, ty, &value, &values, span)?;
                Ok(Some(value))
            }
            ExprKind::RecordUpdate { base, fields } => {
                let Some(base_value) = self.expr(frame, *base)? else {
                    return Ok(None);
                };
                let mut updates = Vec::new();
                for field in fields {
                    let Some(value) = self.updated_field(frame, field, ty)? else {
                        return Ok(None);
                    };
                    updates.push((field.steps().collect(), value));
                }
                self.at(Check::Construction(id));
                self.record_update(ty, &base_value, &updates, span)
                    .map(Some)
            }
            ExprKind::Tuple(elems) => {
                let mut values = Vec::new();
                for &elem in elems {
                    let Some(value) = self.expr(frame, elem)? else {
                        return Ok(None);
                    };
                    values.push(value);
                }
                let SortKind::Adt(ctors) = self.sorts.kind(ty)? else {
                    return self.unknown("tuple", ty).map(Some);
                };
                let ctor = ctors.first().map_or_else(String::new, |c| c.smt.clone());
                Ok(Some(app(&ctor, &values)))
            }
            ExprKind::List { items } => {
                let mut parts = Vec::new();
                for item in items {
                    match item {
                        ListItem::Elem(e) => {
                            let Some(value) = self.expr(frame, *e)? else {
                                return Ok(None);
                            };
                            parts.push(format!("(seq.unit {value})"));
                        }
                        ListItem::Spread(e) => {
                            let Some(value) = self.expr(frame, *e)? else {
                                return Ok(None);
                            };
                            parts.push(value);
                        }
                    }
                }
                let sort = self.sorts.sort(ty)?;
                Ok(Some(match parts.len() {
                    0 => format!("(as seq.empty {sort})"),
                    1 => parts.concat(),
                    _ => app("seq.++", &parts),
                }))
            }
            ExprKind::Binary { op, lhs, rhs, imp } => {
                self.binary(frame, id, *op, *lhs, *rhs, imp, ty, span)
            }
            ExprKind::Not(e) => Ok(self.expr(frame, *e)?.map(|v| not(&v))),
            ExprKind::Neg { operand, imp } => {
                let Some(value) = self.expr(frame, *operand)? else {
                    return Ok(None);
                };
                match imp {
                    OpImpl::Builtin => self.negate(&value, ty, span).map(Some),
                    OpImpl::Call(callee) => {
                        self.op_call(frame, id, callee, &[(value, ty)], ty, span)
                    }
                }
            }
            ExprKind::Interpolate { parts } => {
                let mut texts = Vec::new();
                for part in parts {
                    match part {
                        InterpPart::Text(text) => texts.push(self.text(text)?),
                        InterpPart::Value { expr, debug, show } => {
                            let Some(value) = self.expr(frame, *expr)? else {
                                return Ok(None);
                            };
                            let value_ty = self.ty_of(frame, *expr)?;
                            let at = frame.expr(*expr)?.span;
                            self.shown_call(frame, show.as_ref(), (*expr, &value, value_ty), at);
                            let show = show.as_ref().filter(|_| !*debug);
                            texts.push(self.shown(&value, value_ty, show)?);
                        }
                    }
                }
                Ok(Some(match texts.len() {
                    0 => smt::string(""),
                    1 => texts.concat(),
                    _ => app("str.++", &texts),
                }))
            }
            ExprKind::Panic { kind, message } => self.panic(frame, *kind, *message, span),
            ExprKind::DynCoerce { value, .. } => {
                if self.expr(frame, *value)?.is_none() {
                    return Ok(None);
                }
                self.unknown("dyn", ty).map(Some)
            }
            ExprKind::Contracted { body, .. } => self.expr(frame, *body),
            ExprKind::Refined { value, check } => {
                self.crossing = if let Refine::Fn(params) = &check.shape
                    && flows::written_function(frame.body, *value)
                {
                    Some(params.iter().cloned().map(Flow::Known).collect())
                } else {
                    None
                };
                let proved = self.crossing.clone();
                let result = self.expr(frame, *value)?;
                self.crossing = None;
                let Some(result) = result else {
                    return Ok(None);
                };
                let flow = self.flow(frame, *value);
                self.cross_one(
                    frame,
                    *value,
                    &flow,
                    proved.as_deref(),
                    &Flow::Known(Some(check.shape.clone())),
                );
                if check.shape.checks_value() {
                    self.at(Check::Refined(id));
                    let goal = self.holds(&check.shape, &result, ty, &frame.subst);
                    let text = self.refine_text(&check.shape);
                    self.obligation(
                        Kind::Assertion,
                        goal.clone(),
                        check.span,
                        format!("an assertion in `{}` may fail: {text}", self.short()),
                        "the value may not meet this type".to_owned(),
                    );
                    if let Ok(goal) = goal {
                        self.assume(goal);
                    }
                }
                Ok(Some(result))
            }
            // A part of a call site, and a kind of expression added since:
            // unknown, which is sound.
            ExprKind::CallSite(_) | ExprKind::Error | _ => self.unknown("value", ty).map(Some),
        }
    }

    /// A literal of type `ty`.
    fn literal(&mut self, lit: &Lit, ty: Ty) -> Result<String, Unsupported> {
        Ok(match lit {
            Lit::Int(n) => smt::int(*n),
            Lit::Float(f) => {
                if matches!(self.sorts.kind(ty)?, SortKind::Float { double: false }) {
                    smt::float32(f.narrow)
                } else {
                    smt::float64(f.wide)
                }
            }
            Lit::Str(text) => self.text(text)?,
            _ => return self.unknown("literal", ty),
        })
    }

    /// The string `text`. The solver's characters end before Unicode's do, so
    /// one that it cannot write, or that leaves too few characters above it,
    /// is unknown (D-2942, D-2964).
    fn text(&mut self, text: &str) -> Result<String, Unsupported> {
        if text.chars().all(smt::is_char) {
            Ok(smt::string(text))
        } else {
            self.unknown("text", Ty::STRING)
        }
    }

    /// The value of the local `local`.
    fn local(&mut self, frame: &Frame<'p>, local: LocalId, ty: Ty) -> Result<String, Unsupported> {
        match frame.env.get(&local) {
            Some(value) => Ok(value.clone()),
            None => self.unknown("local", ty),
        }
    }

    /// `Nil`.
    fn nil(&mut self) -> Result<String, Unsupported> {
        self.ctor_value(Ty::NIL, builtin::NIL, &[])
    }

    /// The value of the constructor `ctor` of `ty` applied to `fields`.
    fn ctor_value(
        &mut self,
        ty: Ty,
        ctor: DefId,
        fields: &[String],
    ) -> Result<String, Unsupported> {
        if ctor == builtin::TRUE {
            return Ok("true".to_owned());
        }
        if ctor == builtin::FALSE {
            return Ok("false".to_owned());
        }
        let sort = self.sorts.ctor(ty, ctor)?;
        Ok(app(&sort.smt, fields))
    }

    /// Whether `value` of `ty` was built by `ctor`.
    fn tester(&mut self, ty: Ty, ctor: DefId, value: &str) -> Result<String, Unsupported> {
        if ctor == builtin::TRUE {
            return Ok(value.to_owned());
        }
        if ctor == builtin::FALSE {
            return Ok(not(value));
        }
        let SortKind::Adt(ctors) = self.sorts.kind(ty)? else {
            return Err(Unsupported(
                "a constructor of a type that has none".to_owned(),
            ));
        };
        if ctors.len() == 1 {
            return Ok("true".to_owned());
        }
        let sort = self.sorts.ctor(ty, ctor)?;
        Ok(format!("((_ is {}) {value})", sort.smt))
    }

    /// The field `x.name` of `value`, a value of `ty`.
    fn field(
        &mut self,
        ty: Ty,
        value: &str,
        indexes: &[(DefId, u32)],
    ) -> Result<String, Unsupported> {
        let mut options = Vec::new();
        for &(ctor, index) in indexes {
            let sort = self.sorts.ctor(ty, ctor)?;
            let selector = usize::try_from(index)
                .ok()
                .and_then(|i| sort.fields.get(i))
                .ok_or_else(|| Unsupported("a field out of range".to_owned()))?;
            let test = self.tester(ty, ctor, value)?;
            options.push((test, app(&selector.selector, &[value.to_owned()])));
        }
        let Some((_, last)) = options.pop() else {
            return Err(Unsupported("a field of no constructor".to_owned()));
        };
        Ok(options
            .into_iter()
            .rev()
            .fold(last, |rest, (test, read)| ite(&test, &read, &rest)))
    }

    /// The obligations of a construction of `value` by `ctor` with `fields`:
    /// the refined aliases of the fields, then the invariant (D-2335,
    /// D-2555). The checks of a field whose value is not known are the
    /// value's own: `fields` may be empty for a record update.
    fn construction(
        &mut self,
        ctor: DefId,
        ty: Ty,
        value: &str,
        fields: &[String],
        span: Span,
    ) -> Result<(), Unsupported> {
        let Some((check, contract)) = self.program.ctor_check(ctor) else {
            return Ok(());
        };
        self.rely(Condition::Invariant(ctor));
        let args = type_args(self.program, ty);
        let type_name = self.type_name(ty);
        for field in contract.fields.iter().filter(|f| f.ctor == ctor) {
            let sort = self.sorts.ctor(ty, ctor)?;
            let Some(field_sort) = usize::try_from(field.index)
                .ok()
                .and_then(|i| sort.fields.get(i))
            else {
                continue;
            };
            let part = usize::try_from(field.index)
                .ok()
                .and_then(|i| fields.get(i))
                .cloned()
                .unwrap_or_else(|| app(&field_sort.selector, &[value.to_owned()]));
            let goal = self.holds(&field.refined.shape, &part, field_sort.ty, &args);
            let text = self.refine_text(&field.refined.shape);
            self.obligation(
                Kind::Invariant,
                goal.clone(),
                span,
                format!(
                    "the field `{}` of `{type_name}` may not meet its type: {text}",
                    field.refined.root
                ),
                "this construction may break it".to_owned(),
            );
            if let Ok(goal) = goal {
                self.assume(goal);
            }
        }
        if let Some(clause) = contract.ensures.first() {
            let goal = self.clause(
                check,
                &[value.to_owned()],
                &args,
                Some((&clause.pat, value, ty)),
                clause.cond,
            );
            let text = self.invariant_text(ty);
            self.obligation(
                Kind::Invariant,
                goal.clone(),
                span,
                format!("the invariant of `{type_name}` may fail: {text}"),
                "this construction may break it".to_owned(),
            );
            if let Ok(goal) = goal {
                self.assume(goal);
            }
        }
        Ok(())
    }

    /// `base` with `updates`, a record update of type `ty`: each the steps of
    /// a field path and its new value. Paths that share a beginning share one
    /// copy of what is there, and each copy is a construction (D-1642,
    /// D-2894).
    fn record_update(
        &mut self,
        ty: Ty,
        base: &str,
        updates: &[Replaced<'_>],
        span: Span,
    ) -> Result<String, Unsupported> {
        let Some(&first) = updates.first().and_then(|(steps, _)| steps.first()) else {
            return Ok(base.to_owned());
        };
        let mut options = Vec::new();
        for &(ctor, _) in first {
            let sort = self.sorts.ctor(ty, ctor)?;
            let mut fields: Vec<String> = sort
                .fields
                .iter()
                .map(|f| app(&f.selector, &[base.to_owned()]))
                .collect();
            let test = self.tester(ty, ctor, base)?;
            let save = self.pc.len();
            self.enter(test.clone());
            for (i, (slot, field)) in fields.iter_mut().zip(&sort.fields).enumerate() {
                // The updates in this field, with the rest of their paths.
                let mut here = Vec::new();
                for (steps, new) in updates {
                    if let Some((head, rest)) = steps.split_first()
                        && let Some(&(_, index)) = head.iter().find(|(c, _)| *c == ctor)
                        && usize::try_from(index) == Ok(i)
                    {
                        here.push((rest.to_vec(), new.clone()));
                    }
                }
                match here.as_slice() {
                    [] => {}
                    [(rest, new)] if rest.is_empty() => slot.clone_from(new),
                    inner => *slot = self.record_update(field.ty, slot, inner, span)?,
                }
            }
            let value = app(&sort.smt, &fields);
            self.construction(ctor, ty, &value, &fields, span)?;
            self.pc.truncate(save);
            options.push((test, value));
        }
        let Some((_, last)) = options.pop() else {
            return Ok(base.to_owned());
        };
        Ok(options
            .into_iter()
            .rev()
            .fold(last, |rest, (test, value)| ite(&test, &value, &rest)))
    }

    /// The text of `value` in an interpolation, which `show` gives: an unknown
    /// function of the value where that is a function of it, as debug printing
    /// is for every type, and an unknown text elsewhere. A type may write a
    /// `show` with effects, and a type parameter may stand for such a type, so
    /// two calls may give two texts (D-3091).
    fn shown(&mut self, value: &str, ty: Ty, show: Option<&Callee>) -> Result<String, Unsupported> {
        if let Some(show) = show
            && (self.def_depth == 0 || !self.program.is_function(show))
        {
            return self.unknown("show", Ty::STRING);
        }
        let sort = self.sorts.sort(ty)?;
        let name = sym(&format!(
            "{} {}",
            if show.is_some() { "show" } else { "debug" },
            self.sorts.display(ty)
        ));
        if self.logic.insert(name.clone(), Logic::Done).is_none() {
            self.decls
                .push(format!("(declare-fun {name} ({sort}) String)"));
        }
        Ok(app(&name, &[value.to_owned()]))
    }

    /// `panic` or `todo`: an obligation that the path does not reach it.
    fn panic(
        &mut self,
        frame: &mut Frame<'p>,
        kind: PanicKind,
        message: Option<ExprId>,
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        if let Some(message) = message
            && self.expr(frame, message)?.is_none()
        {
            return Ok(None);
        }
        let word = match kind {
            PanicKind::Panic => "panic",
            PanicKind::Todo => "todo",
        };
        self.obligation(
            Kind::Panic,
            Ok("false".to_owned()),
            span,
            format!("`{}` may reach `{word}`", self.short()),
            "this may be reached".to_owned(),
        );
        Ok(None)
    }

    /// A block's statements, then its tail.
    fn block(
        &mut self,
        frame: &mut Frame<'p>,
        id: ExprId,
        stmts: &'p [Stmt],
        tail: Option<ExprId>,
    ) -> Result<Option<String>, Unsupported> {
        let scope = self.lets_scope();
        let result = self.block_inner(frame, id, stmts, tail);
        let lets = self.end_lets_scope(scope);
        Ok(result?.map(|value| Self::wrap(&lets, value)))
    }

    fn block_inner(
        &mut self,
        frame: &mut Frame<'p>,
        block: ExprId,
        stmts: &'p [Stmt],
        tail: Option<ExprId>,
    ) -> Result<Option<String>, Unsupported> {
        for (index, stmt) in (0_u32..).zip(stmts) {
            match stmt {
                Stmt::Let { pat, init } => {
                    let Some(value) = self.expr(frame, *init)? else {
                        return Ok(None);
                    };
                    let flow = self.flow(frame, *init);
                    self.bind_flows(frame, pat, &flow);
                    let ty = subst(self.program, pat.ty, &frame.subst);
                    self.bind_pat(frame, pat, &value, ty)?;
                    let made = frame.expr(*init)?;
                    if let PatKind::Bind(local) = pat.kind
                        && matches!(made.kind, ExprKind::Closure { .. })
                    {
                        let closure = self.bound_closure(frame, *init, made.span);
                        frame.closures.insert(local, Rc::new(closure));
                    }
                }
                Stmt::Expr(e) => {
                    if self.expr(frame, *e)?.is_none() {
                        return Ok(None);
                    }
                }
                // A message is evaluated only once the check has failed, so
                // the proof neither reads nor proves it (D-2839).
                Stmt::Assert { cond, .. } => {
                    let check = Check::Assert { block, index };
                    let Some(value) = self.condition(frame, *cond, Inside::Check(check))? else {
                        return Ok(None);
                    };
                    let span = frame.expr(*cond)?.span;
                    let text = self.program.source(span);
                    self.at(check);
                    self.obligation(
                        Kind::Assertion,
                        Ok(value.clone()),
                        span,
                        format!("an assertion in `{}` may fail: `{text}`", self.short()),
                        "this may not hold".to_owned(),
                    );
                    self.assume(value);
                }
                Stmt::LetAssert { pat, init, .. } => {
                    let Some(value) = self.expr(frame, *init)? else {
                        return Ok(None);
                    };
                    let flow = self.flow(frame, *init);
                    self.bind_flows(frame, pat, &flow);
                    let ty = subst(self.program, pat.ty, &frame.subst);
                    let conds = self.match_pat(pat, &value, ty, &mut Vec::new())?;
                    let goal = and(&conds);
                    self.at(Check::Pattern { block, index });
                    self.obligation(
                        Kind::Pattern,
                        Ok(goal.clone()),
                        pat.span,
                        format!(
                            "the pattern of a `let assert` in `{}` may not match",
                            self.short()
                        ),
                        "the value may not match this".to_owned(),
                    );
                    self.assume(goal);
                    self.bind_pat(frame, pat, &value, ty)?;
                }
                _ => {
                    return Err(Unsupported(
                        "a kind of statement the prover lacks".to_owned(),
                    ));
                }
            }
        }
        match tail {
            Some(tail) => self.expr(frame, tail),
            None => self.nil().map(Some),
        }
    }

    /// Binds the names of the irrefutable or matched pattern `pat` to the
    /// parts of `value`, a value of `ty`.
    fn bind_pat(
        &mut self,
        frame: &mut Frame<'p>,
        pat: &Pat,
        value: &str,
        ty: Ty,
    ) -> Result<(), Unsupported> {
        let mut binds = Vec::new();
        self.apart.clear();
        self.match_pat(pat, value, ty, &mut binds)?;
        self.apart_are_of_language();
        for (local, term, local_ty) in binds {
            let hint = frame
                .body
                .local(local)
                .map_or("x", |l| self.program.text(l.name));
            let bound = self.bind(hint, local_ty, term)?;
            self.of_language(&bound, local_ty);
            frame.env.insert(local, bound);
        }
        Ok(())
    }

    /// The conditions under which `pat` matches `value`, a value of `ty`,
    /// with the terms its names bind pushed to `binds`.
    #[expect(clippy::too_many_lines, reason = "one arm per kind of pattern")]
    fn match_pat(
        &mut self,
        pat: &Pat,
        value: &str,
        ty: Ty,
        binds: &mut Vec<Bound>,
    ) -> Result<Vec<String>, Unsupported> {
        let mut conds = Vec::new();
        match &pat.kind {
            PatKind::Wild => {}
            PatKind::Bind(local) => binds.push((*local, value.to_owned(), ty)),
            PatKind::As { pat: inner, local } => {
                binds.push((*local, value.to_owned(), ty));
                let inner_conds = self.match_pat(inner, value, ty, binds)?;
                conds.extend(inner_conds);
            }
            PatKind::Lit(lit) => {
                let lit = self.literal(lit, ty)?;
                conds.push(eq(value, &lit));
            }
            PatKind::Ctor { ctor, fields } => {
                let tester = self.tester(ty, *ctor, value)?;
                if tester == "true" {
                    self.apart.push((value.to_owned(), ty));
                }
                conds.push(tester);
                if !fields.is_empty() {
                    let sort = self.sorts.ctor(ty, *ctor)?;
                    for (index, field_pat) in fields {
                        let field = usize::try_from(*index)
                            .ok()
                            .and_then(|i| sort.fields.get(i))
                            .ok_or_else(|| Unsupported("a field out of range".to_owned()))?;
                        let piece = app(&field.selector, &[value.to_owned()]);
                        let inner = self.match_pat(field_pat, &piece, field.ty, binds)?;
                        conds.extend(inner);
                    }
                }
            }
            PatKind::Tuple(pats) => {
                let SortKind::Adt(ctors) = self.sorts.kind(ty)? else {
                    return Err(Unsupported("a tuple pattern of another type".to_owned()));
                };
                let fields = ctors.into_iter().next().map_or_else(Vec::new, |c| c.fields);
                for (field_pat, field) in pats.iter().zip(fields) {
                    let piece = app(&field.selector, &[value.to_owned()]);
                    let inner = self.match_pat(field_pat, &piece, field.ty, binds)?;
                    conds.extend(inner);
                }
            }
            PatKind::List {
                prefix,
                rest,
                suffix,
            } => {
                let elem = type_args(self.program, ty)
                    .first()
                    .copied()
                    .unwrap_or(Ty::ERROR);
                let len = format!("(seq.len {value})");
                let fixed = prefix.len().saturating_add(suffix.len());
                let fixed_i = i128::try_from(fixed).unwrap_or(i128::MAX);
                conds.push(if rest.is_some() {
                    format!("(>= {len} {fixed})")
                } else {
                    eq(&len, &fixed.to_string())
                });
                for (i, p) in prefix.iter().enumerate() {
                    let piece = format!("(seq.nth {value} {i})");
                    let inner = self.match_pat(p, &piece, elem, binds)?;
                    conds.extend(inner);
                }
                let suffix_len = i128::try_from(suffix.len()).unwrap_or(i128::MAX);
                for (j, p) in suffix.iter().enumerate() {
                    let back = suffix_len.saturating_sub(i128::try_from(j).unwrap_or(0));
                    let piece = format!("(seq.nth {value} (- {len} {back}))");
                    let inner = self.match_pat(p, &piece, elem, binds)?;
                    conds.extend(inner);
                }
                if let Some(rest) = rest {
                    let piece = format!(
                        "(seq.extract {value} {} (- {len} {}))",
                        prefix.len(),
                        smt::int(fixed_i)
                    );
                    let inner = self.match_pat(rest, &piece, ty, binds)?;
                    conds.extend(inner);
                }
            }
            PatKind::Or(alternatives) => {
                let mut options: Vec<(String, Vec<Bound>)> = Vec::new();
                // What one alternative takes apart may not be there in another.
                let apart = self.apart.len();
                for alternative in alternatives {
                    let mut alt_binds = Vec::new();
                    let alt_conds = self.match_pat(alternative, value, ty, &mut alt_binds)?;
                    self.apart.truncate(apart);
                    options.push((and(&alt_conds), alt_binds));
                }
                conds.push(or(&options
                    .iter()
                    .map(|(c, _)| c.clone())
                    .collect::<Vec<_>>()));
                if let Some((_, first)) = options.first() {
                    for (k, (local, _, local_ty)) in first.iter().enumerate() {
                        let mut chain: Option<String> = None;
                        for (cond, alt_binds) in options.iter().rev() {
                            let term = alt_binds
                                .iter()
                                .find(|(l, _, _)| l == local)
                                .or_else(|| alt_binds.get(k))
                                .map_or_else(String::new, |(_, t, _)| t.clone());
                            chain = Some(match chain {
                                None => term,
                                Some(rest) => ite(cond, &term, &rest),
                            });
                        }
                        binds.push((*local, chain.unwrap_or_default(), *local_ty));
                    }
                }
            }
            _ => return Err(Unsupported("a kind of pattern the prover lacks".to_owned())),
        }
        Ok(conds)
    }
}

impl<'p> Encoder<'p> {
    /// A `case`: each arm's value under the condition that it is taken, the
    /// earlier arms' conditions false.
    fn case(
        &mut self,
        frame: &mut Frame<'p>,
        subjects: &[ExprId],
        arms: &'p [thir::Arm],
        ty: Ty,
    ) -> Result<Option<String>, Unsupported> {
        let mut values = Vec::new();
        let mut flows = Vec::new();
        // Whether a subject may be a value that no arm matches, which only the
        // solver has (D-3030).
        let mut open = false;
        for &subject in subjects {
            let Some(value) = self.expr(frame, subject)? else {
                return Ok(None);
            };
            flows.push(self.flow(frame, subject));
            let subject_ty = self.ty_of(frame, subject)?;
            open |= self.sorts.holds_extra(subject_ty);
            let value = if self.def_depth == 0 && value.starts_with('(') {
                self.bind("subject", subject_ty, value)?
            } else {
                value
            };
            values.push((value, subject_ty));
        }
        // That an arm was not taken. The closed term leaves out an arm that
        // gives no value, so that such an arm was not taken is something only
        // a run knows.
        let mut before: Vec<Cond> = Vec::new();
        // For each arm that produces a value, when it is taken, what holds
        // after it, and its value.
        let mut results: Vec<(String, String, String)> = Vec::new();
        let mut ends = false;
        let mut checked = false;
        for arm in arms {
            let scope = self.lets_scope();
            let mut binds = Vec::new();
            let mut conds = Vec::new();
            self.apart.clear();
            for (pat, flow) in arm.pats.iter().zip(&flows) {
                self.bind_flows(frame, pat, flow);
            }
            for (pat, (value, subject_ty)) in arm.pats.iter().zip(&values) {
                let matched = self.match_pat(pat, value, *subject_ty, &mut binds)?;
                conds.extend(matched);
            }
            let mut parts = Vec::new();
            for (local, term, local_ty) in binds {
                let hint = frame
                    .body
                    .local(local)
                    .map_or("x", |l| self.program.text(l.name));
                let bound = self.bind(hint, local_ty, term)?;
                parts.push((bound.clone(), local_ty));
                frame.env.insert(local, bound);
            }
            let matched = and(&conds);
            let save = self.pc.len();
            self.pc.extend(before.iter().cloned());
            self.enter(matched.clone());
            // The parts are values where the arm matches.
            self.apart_are_of_language();
            for (part, part_ty) in parts {
                self.of_language(&part, part_ty);
            }
            let mut taken = matched;
            let mut diverged = false;
            if let Some(guard) = arm.guard {
                match self.expr(frame, guard)? {
                    Some(value) => {
                        self.enter(value.clone());
                        taken = and(&[taken, value]);
                    }
                    None => diverged = true,
                }
            }
            let body = if diverged {
                None
            } else {
                self.expr(frame, arm.body)?
            };
            // The value is the arm's where the arm is taken, whatever the
            // checks in it say.
            let passed = self.pc.get(save..).unwrap_or_default();
            checked |= passed.iter().any(|c| !c.sure);
            let conds = |sure: bool| -> Vec<String> {
                passed
                    .iter()
                    .filter(|c| c.sure || !sure)
                    .map(|c| c.holds.clone())
                    .collect()
            };
            let (exit, after) = (and(&conds(true)), and(&conds(false)));
            self.pc.truncate(save);
            let lets = self.end_lets_scope(scope);
            let taken = Self::wrap(&lets, taken);
            let gives = body.is_some();
            if let Some(value) = body {
                let exit = if self.def_depth > 0 {
                    let mut all: Vec<String> = before.iter().map(|c| c.holds.clone()).collect();
                    all.push(taken.clone());
                    and(&all)
                } else {
                    exit
                };
                results.push((exit, after, Self::wrap(&lets, value)));
            } else {
                ends = true;
            }
            before.push(Cond {
                holds: not(&taken),
                sure: gives,
            });
        }
        self.arms_value(results, ends, checked, open, ty)
    }

    /// The value of a `case` whose arms give `results`: for each that produces
    /// a value, when it is taken, what holds after it, and its value. `ends`
    /// says that another arm produces none, `checked` that an arm checks
    /// something, and `open` that a value of the solver may match no arm.
    fn arms_value(
        &mut self,
        results: Vec<(String, String, String)>,
        ends: bool,
        checked: bool,
        open: bool,
        ty: Ty,
    ) -> Result<Option<String>, Unsupported> {
        let Some((last_exit, _, last)) = results.last().cloned() else {
            return Ok(None);
        };
        // A run is in one of the arms. A closed term is one for every value of
        // the solver, so where no arm gives a value it says so (D-3031).
        let last = if self.def_depth > 0 && (ends || open) {
            let none = self.no_value(ty)?;
            ite(&last_exit, &last, &none)
        } else {
            last
        };
        let value = results
            .iter()
            .rev()
            .skip(1)
            .fold(last, |rest, (exit, _, value)| ite(exit, value, &rest));
        // One of the arms is taken. When one of them never gives a value, or
        // checks something, or a value of the solver matches none, the rest is
        // what a run knows once it is here, and no more than that: the closed
        // term has a value there too.
        if !ends && !open {
            let exits: Vec<String> = results.iter().map(|(e, _, _)| e.clone()).collect();
            self.enter(or(&exits));
        }
        if ends || checked || open {
            let after: Vec<String> = results.into_iter().map(|(_, a, _)| a).collect();
            self.assume(or(&after));
        }
        Ok(Some(value))
    }

    /// A binary operator.
    #[expect(clippy::too_many_arguments, reason = "the parts of the operator")]
    fn binary(
        &mut self,
        frame: &mut Frame<'p>,
        id: ExprId,
        op: BinOpKind,
        lhs: ExprId,
        rhs: ExprId,
        imp: &'p OpImpl,
        ty: Ty,
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        if matches!(op, BinOpKind::And | BinOpKind::Or) {
            let Some(left) = self.expr(frame, lhs)? else {
                return Ok(None);
            };
            let and_op = op == BinOpKind::And;
            let save = self.pc.len();
            self.enter(if and_op { left.clone() } else { not(&left) });
            let right = self.expr(frame, rhs)?;
            self.pc.truncate(save);
            return Ok(Some(match right {
                Some(right) if and_op => and(&[left, right]),
                Some(right) => or(&[left, right]),
                None => {
                    self.assume(if and_op { not(&left) } else { left });
                    (if and_op { "false" } else { "true" }).to_owned()
                }
            }));
        }
        let Some(left) = self.expr(frame, lhs)? else {
            return Ok(None);
        };
        let Some(right) = self.expr(frame, rhs)? else {
            return Ok(None);
        };
        let operand = self.ty_of(frame, lhs)?;
        match imp {
            OpImpl::Builtin => self.builtin(op, &left, &right, operand, span).map(Some),
            OpImpl::Call(callee) => {
                let comparison = matches!(
                    op,
                    BinOpKind::Lt | BinOpKind::Le | BinOpKind::Gt | BinOpKind::Ge
                );
                if operand == Ty::STRING {
                    return Ok(Some(match op {
                        BinOpKind::Add => app("str.++", &[left, right]),
                        BinOpKind::Lt => app("str.<", &[left, right]),
                        BinOpKind::Le => app("str.<=", &[left, right]),
                        BinOpKind::Gt => app("str.<", &[right, left]),
                        BinOpKind::Ge => app("str.<=", &[right, left]),
                        BinOpKind::Or
                        | BinOpKind::And
                        | BinOpKind::Eq
                        | BinOpKind::Ne
                        | BinOpKind::BitOr
                        | BinOpKind::BitXor
                        | BinOpKind::BitAnd
                        | BinOpKind::Shl
                        | BinOpKind::Shr
                        | BinOpKind::Sub
                        | BinOpKind::Mul
                        | BinOpKind::Div
                        | BinOpKind::Rem => return self.unknown("string", ty).map(Some),
                    }));
                }
                let ret = if comparison { Ty::ORDER } else { ty };
                let Some(result) = self.op_call(
                    frame,
                    id,
                    callee,
                    &[(left, operand), (right, operand)],
                    ret,
                    span,
                )?
                else {
                    return Ok(None);
                };
                if !comparison {
                    return Ok(Some(result));
                }
                let less = self.tester(Ty::ORDER, builtin::LESS, &result)?;
                let greater = self.tester(Ty::ORDER, builtin::GREATER, &result)?;
                Ok(Some(match op {
                    BinOpKind::Lt => less,
                    BinOpKind::Le => not(&greater),
                    BinOpKind::Gt => greater,
                    BinOpKind::Ge => not(&less),
                    BinOpKind::Or
                    | BinOpKind::And
                    | BinOpKind::Eq
                    | BinOpKind::Ne
                    | BinOpKind::BitOr
                    | BinOpKind::BitXor
                    | BinOpKind::BitAnd
                    | BinOpKind::Shl
                    | BinOpKind::Shr
                    | BinOpKind::Add
                    | BinOpKind::Sub
                    | BinOpKind::Mul
                    | BinOpKind::Div
                    | BinOpKind::Rem => result,
                }))
            }
        }
    }

    /// An operator that calls a function of its operand's type.
    fn op_call(
        &mut self,
        frame: &Frame<'p>,
        id: ExprId,
        callee: &'p Callee,
        args: &[(String, Ty)],
        ret: Ty,
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        if let Callee::Iface { .. } | Callee::Dyn { .. } = callee {
            return self.interface_call(frame, id, callee, args, ret, span);
        }
        if let Callee::Fn { def, ty_args, .. } = callee {
            let ty_args: Vec<Ty> = ty_args
                .iter()
                .map(|&t| subst(self.program, t, &frame.subst))
                .collect();
            if let Some(expr) = frame.body.expr(id) {
                self.cross_operands(frame, *def, &ty_args, &expr.kind.children());
            }
            self.at(Check::Requires(id));
            return self.call_named(*def, &ty_args, args, ret, span);
        }
        self.unknown("op", ret).map(Some)
    }

    /// A built-in operator on values of `ty`.
    fn builtin(
        &mut self,
        op: BinOpKind,
        l: &str,
        r: &str,
        ty: Ty,
        span: Span,
    ) -> Result<String, Unsupported> {
        let kind = self.sorts.kind(ty)?;
        if op == BinOpKind::Eq {
            return self.equality(l, r, ty, span);
        }
        if op == BinOpKind::Ne {
            return self.equality(l, r, ty, span).map(|t| not(&t));
        }
        match kind {
            SortKind::Int { width, signed, .. } => self.int_op(op, l, r, ty, width, signed, span),
            SortKind::Float { double } if op == BinOpKind::Rem => {
                let name = sym(if double {
                    "float.rem.64"
                } else {
                    "float.rem.32"
                });
                if self.logic.insert(name.clone(), Logic::Done).is_none() {
                    let sort = self.sorts.sort(ty)?;
                    self.decls
                        .push(format!("(declare-fun {name} ({sort} {sort}) {sort})"));
                }
                Ok(app(&name, &[l.to_owned(), r.to_owned()]))
            }
            SortKind::Float { double } => Ok(float_op(op, l, r, double)),
            SortKind::Bool => Ok(match op {
                BinOpKind::Lt => and(&[not(l), r.to_owned()]),
                BinOpKind::Le => or(&[not(l), r.to_owned()]),
                BinOpKind::Gt => and(&[l.to_owned(), not(r)]),
                BinOpKind::Ge => or(&[l.to_owned(), not(r)]),
                BinOpKind::Or
                | BinOpKind::And
                | BinOpKind::Eq
                | BinOpKind::Ne
                | BinOpKind::BitOr
                | BinOpKind::BitXor
                | BinOpKind::BitAnd
                | BinOpKind::Shl
                | BinOpKind::Shr
                | BinOpKind::Add
                | BinOpKind::Sub
                | BinOpKind::Mul
                | BinOpKind::Div
                | BinOpKind::Rem => return self.unknown("bool", Ty::BOOL),
            }),
            SortKind::Str | SortKind::Seq(_) | SortKind::Adt(_) | SortKind::Opaque => {
                let result_ty = if matches!(
                    op,
                    BinOpKind::Lt | BinOpKind::Le | BinOpKind::Gt | BinOpKind::Ge
                ) {
                    Ty::BOOL
                } else {
                    ty
                };
                self.unknown("op", result_ty)
            }
        }
    }

    /// A built-in operator on an integer type.
    #[expect(clippy::too_many_arguments, reason = "the operator and its type")]
    fn int_op(
        &mut self,
        op: BinOpKind,
        l: &str,
        r: &str,
        ty: Ty,
        width: u32,
        signed: bool,
        span: Span,
    ) -> Result<String, Unsupported> {
        let args = [l.to_owned(), r.to_owned()];
        let term = match op {
            BinOpKind::Lt => return Ok(app("<", &args)),
            BinOpKind::Le => return Ok(app("<=", &args)),
            BinOpKind::Gt => return Ok(app(">", &args)),
            BinOpKind::Ge => return Ok(app(">=", &args)),
            BinOpKind::Add => app("+", &args),
            BinOpKind::Sub => app("-", &args),
            BinOpKind::Mul => app("*", &args),
            BinOpKind::Div | BinOpKind::Rem => {
                let nonzero = not(&eq(r, "0"));
                self.obligation(
                    Kind::Division,
                    Ok(nonzero.clone()),
                    span,
                    format!("`{}` may divide by zero", self.short()),
                    "the divisor may be zero".to_owned(),
                );
                self.assume(nonzero);
                app(
                    if op == BinOpKind::Div {
                        "cheby.div"
                    } else {
                        "cheby.rem"
                    },
                    &args,
                )
            }
            BinOpKind::BitAnd | BinOpKind::BitOr | BinOpKind::BitXor => {
                let name = if op == BinOpKind::BitAnd {
                    "int.and"
                } else if op == BinOpKind::BitOr {
                    "int.or"
                } else {
                    "int.xor"
                };
                let f = self.int_fn(&format!("{name}.{width}.{signed}"));
                // Only an `Int` on JS can leave its range (§5.4.6).
                let may_overflow = self.level == Level::Strict(Target::Js) && ty == Ty::INT;
                return Ok(self.unmodelled(app(&f, &args), ty, may_overflow, span));
            }
            BinOpKind::Shl | BinOpKind::Shr => {
                let in_range = and(&[format!("(<= 0 {r})"), format!("(< {r} {width})")]);
                self.obligation(
                    Kind::Shift,
                    Ok(in_range.clone()),
                    span,
                    format!("a shift in `{}` may be out of range", self.short()),
                    format!("the amount may be negative or at least {width}"),
                );
                self.assume(in_range);
                let literal = r.parse::<u32>().ok().filter(|&n| n < 127);
                match (op, literal) {
                    (BinOpKind::Shl, Some(n)) => format!("(* {l} {})", 1_i128 << n),
                    (BinOpKind::Shr, Some(n)) => format!("(div {l} {})", 1_i128 << n),
                    _ => {
                        let name = if op == BinOpKind::Shl {
                            "int.shl"
                        } else {
                            "int.shr"
                        };
                        let f = self.int_fn(&format!("{name}.{width}.{signed}"));
                        let may_overflow = op == BinOpKind::Shl;
                        return Ok(self.unmodelled(app(&f, &args), ty, may_overflow, span));
                    }
                }
            }
            BinOpKind::Eq | BinOpKind::Ne | BinOpKind::And | BinOpKind::Or => {
                return self.unknown("op", ty);
            }
        };
        Ok(self.in_range(term, ty, span))
    }

    /// Whether an overflow of a sized integer here is an obligation: always at
    /// the strict level, and at the first where a condition or a definition
    /// needs the value. A proof may not assume that something has a value
    /// which nothing computes once a build leaves the condition out, or on
    /// which a definition rests (D-3000). An `assert` stays in every build, so
    /// its arithmetic is as the rest of a body's.
    fn needs_value(&self) -> bool {
        matches!(self.level, Level::Strict(_))
            || self.total
            || self
                .within
                .iter()
                .any(|inside| !matches!(inside, Inside::Check(Check::Assert { .. })))
    }

    /// `term`, an integer operation the prover does not model: where its value
    /// is needed an obligation that it stays in range, which cannot be stated
    /// when `may_overflow`, and after it the fact that it did.
    fn unmodelled(&mut self, term: String, ty: Ty, may_overflow: bool, span: Span) -> String {
        if let Some((lo, hi)) = self.range(ty) {
            if may_overflow && self.needs_value() {
                let shown = self.sorts.display(ty);
                self.obligation(
                    Kind::Overflow,
                    Err(Unsupported(
                        "the prover does not model this operator's bits".to_owned(),
                    )),
                    span,
                    format!("arithmetic in `{}` may overflow `{shown}`", self.short()),
                    "this may overflow".to_owned(),
                );
            }
            self.assume(and(&[
                format!("(<= {} {term})", smt::int(lo)),
                format!("(<= {term} {})", smt::int(hi)),
            ]));
        }
        term
    }

    /// An unknown function of two integers.
    fn int_fn(&mut self, name: &str) -> String {
        let name = sym(name);
        if self.logic.insert(name.clone(), Logic::Done).is_none() {
            self.decls
                .push(format!("(declare-fun {name} (Int Int) Int)"));
        }
        name
    }

    /// `term`, the result of integer arithmetic of type `ty`: where its value
    /// is needed an obligation that it stays in range, and after it the fact
    /// that it did, since otherwise it panicked (D-2347, D-3000).
    fn in_range(&mut self, term: String, ty: Ty, span: Span) -> String {
        if let Some((lo, hi)) = self.range(ty) {
            let cond = and(&[
                format!("(<= {} {term})", smt::int(lo)),
                format!("(<= {term} {})", smt::int(hi)),
            ]);
            if self.needs_value() {
                let shown = self.sorts.display(ty);
                self.obligation(
                    Kind::Overflow,
                    Ok(cond.clone()),
                    span,
                    format!("arithmetic in `{}` may overflow `{shown}`", self.short()),
                    "this may overflow".to_owned(),
                );
            }
            if self.def_depth == 0 {
                self.assume(cond);
            }
        }
        term
    }

    /// `-value`.
    fn negate(&mut self, value: &str, ty: Ty, span: Span) -> Result<String, Unsupported> {
        match self.sorts.kind(ty)? {
            SortKind::Int { .. } => Ok(self.in_range(format!("(- {value})"), ty, span)),
            SortKind::Float { .. } => Ok(format!("(fp.neg {value})")),
            SortKind::Bool
            | SortKind::Str
            | SortKind::Seq(_)
            | SortKind::Adt(_)
            | SortKind::Opaque => self.unknown("neg", ty),
        }
    }

    /// `l == r` on `ty`, with the obligation that it reaches no function
    /// value or handle (§3.13, D-2548).
    fn equality(&mut self, l: &str, r: &str, ty: Ty, span: Span) -> Result<String, Unsupported> {
        let reach = reach(self.program, ty, &mut Vec::new());
        let shown = self.sorts.display(ty);
        match reach {
            Reach::Never => {}
            Reach::Always => self.obligation(
                Kind::Equality,
                Ok("false".to_owned()),
                span,
                format!(
                    "`==` in `{}` reaches a function value or a handle",
                    self.short()
                ),
                format!("`{shown}` is compared here"),
            ),
            Reach::Maybe => self.obligation(
                Kind::Equality,
                Err(Unsupported(format!(
                    "a value of `{shown}` may hold a function value or a handle"
                ))),
                span,
                format!(
                    "`==` in `{}` may reach a function value or a handle",
                    self.short()
                ),
                format!("`{shown}` is compared here"),
            ),
        }
        if matches!(self.sorts.kind(ty)?, SortKind::Float { .. }) {
            return Ok(format!(
                "(or (fp.eq {l} {r}) (and (fp.isNaN {l}) (fp.isNaN {r})))"
            ));
        }
        if self.holds_float(ty, &mut Vec::new()) {
            // An unknown function of the two values: `==` is one of them,
            // whatever the type, since equal terms are one value (D-2887), and
            // one value equals itself (§3.3.2).
            let sort = self.sorts.sort(ty)?;
            let name = sym(&format!("equal {shown}"));
            if self.logic.insert(name.clone(), Logic::Done).is_none() {
                self.decls
                    .push(format!("(declare-fun {name} ({sort} {sort}) Bool)"));
            }
            let args = [l.to_owned(), r.to_owned()];
            return Ok(or(&[eq(l, r), app(&name, &args)]));
        }
        Ok(eq(l, r))
    }

    /// Whether a value of `ty` holds a `Bytes`.
    fn holds_bytes(&self, ty: Ty, seen: &mut Vec<Ty>) -> bool {
        if seen.contains(&ty) {
            return false;
        }
        seen.push(ty);
        let program = self.program;
        match program.kind(ty) {
            TyKind::Named { def, args } => {
                *def == builtin::BYTES
                    || args.iter().any(|&a| self.holds_bytes(a, seen))
                    || program
                        .inside(*def, args)
                        .into_iter()
                        .any(|t| self.holds_bytes(t, seen))
            }
            TyKind::Tuple(elems) => elems.iter().any(|&e| self.holds_bytes(e, seen)),
            TyKind::Fn { .. }
            | TyKind::Param(_)
            | TyKind::Dyn { .. }
            | TyKind::Never
            | TyKind::Error => false,
        }
    }

    /// Whether `==` on `ty` may differ from the solver's equality of the
    /// whole: a float inside it, whose `==` is reflexive (§3.3.2), a value of
    /// an unknown sort, such as a `Map`, whose equal values the solver may hold
    /// apart (D-2848), or one of a type of std with an equality of its own, such
    /// as two heaps that hold the same elements in another order (D-3092).
    fn holds_float(&self, ty: Ty, seen: &mut Vec<Ty>) -> bool {
        let program = self.program;
        match program.kind(ty) {
            TyKind::Named { def, args } => {
                if *def == builtin::FLOAT
                    || *def == builtin::F32
                    || *def == builtin::MAP
                    || *def == builtin::SET
                    || super::sorts::is_external(program, *def)
                    || program.has_equality(*def)
                {
                    return true;
                }
                if seen.contains(&ty) {
                    return false;
                }
                seen.push(ty);
                if args.iter().any(|&a| self.holds_float(a, seen)) {
                    return true;
                }
                program
                    .inside(*def, args)
                    .into_iter()
                    .any(|t| self.holds_float(t, seen))
            }
            TyKind::Tuple(elems) => elems.iter().any(|&e| self.holds_float(e, seen)),
            TyKind::Fn { .. } | TyKind::Param(_) | TyKind::Dyn { .. } => true,
            TyKind::Never | TyKind::Error => false,
        }
    }
}

/// A built-in operator on floats, with the total order and the reflexive
/// equality of §3.3.2 and §5.4.4.
fn float_op(op: BinOpKind, l: &str, r: &str, double: bool) -> String {
    let lt = |a: &str, b: &str| {
        format!("(and (not (fp.isNaN {a})) (or (fp.isNaN {b}) (fp.lt {a} {b})))")
    };
    let same =
        |a: &str, b: &str| format!("(or (fp.eq {a} {b}) (and (fp.isNaN {a}) (fp.isNaN {b})))");
    let rem = if double {
        "float.rem.64"
    } else {
        "float.rem.32"
    };
    match op {
        BinOpKind::Lt => lt(l, r),
        BinOpKind::Gt => lt(r, l),
        BinOpKind::Le => format!("(or {} {})", lt(l, r), same(l, r)),
        BinOpKind::Ge => format!("(or {} {})", lt(r, l), same(l, r)),
        BinOpKind::Add => format!("(fp.add RNE {l} {r})"),
        BinOpKind::Sub => format!("(fp.sub RNE {l} {r})"),
        BinOpKind::Mul => format!("(fp.mul RNE {l} {r})"),
        BinOpKind::Div => format!("(fp.div RNE {l} {r})"),
        BinOpKind::Or
        | BinOpKind::And
        | BinOpKind::Eq
        | BinOpKind::Ne
        | BinOpKind::BitOr
        | BinOpKind::BitXor
        | BinOpKind::BitAnd
        | BinOpKind::Shl
        | BinOpKind::Shr
        | BinOpKind::Rem => format!("({} {l} {r})", sym(rem)),
    }
}

/// The type of which `ty` is an instance.
fn type_of(program: &Program<'_>, ty: Ty) -> Option<DefId> {
    match program.kind(ty) {
        TyKind::Named { def, .. } => Some(*def),
        TyKind::Tuple(_)
        | TyKind::Fn { .. }
        | TyKind::Param(_)
        | TyKind::Dyn { .. }
        | TyKind::Never
        | TyKind::Error => None,
    }
}

/// The local function of `frame` that the callee `target` names, whose call
/// evaluates nothing before the arguments.
fn local_fn_of<'p>(frame: &Frame<'p>, target: ExprId) -> Result<Option<LocalFn<'p>>, Unsupported> {
    let kind = &frame.expr(target)?.kind;
    let (ExprKind::Local(local) | ExprKind::SelfRef { local }) = kind else {
        return Ok(None);
    };
    Ok(frame.local_fns.get(local).copied())
}

impl<'p> Encoder<'p> {
    /// A call.
    fn call(
        &mut self,
        frame: &mut Frame<'p>,
        id: ExprId,
        callee: &'p Callee,
        args: &'p [ExprId],
        ty: Ty,
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        // The types written for the arguments, which the function values in
        // them cross (D-2546).
        let (declared, shapes, ty_args) = self.callee_types(frame, callee, args, ty);
        let crossing = Crossing {
            declared: &declared,
            shapes: &shapes,
            ty_args: &ty_args,
            to: match callee {
                Callee::Fn { def, .. } => Some(*def),
                Callee::Ctor { .. } => type_of(self.program, ty),
                Callee::Iface { .. } | Callee::Dyn { .. } | Callee::Value(_) | _ => None,
            },
        };
        if let Callee::Fn { def, .. } = callee
            && let Some(model @ (Model::Body | Model::Calls(_))) = self.model(*def)
            && self.is_higher_order(*def)
        {
            return self.call_higher(frame, *def, model, args, &crossing, ty, span, id);
        }
        let order: Vec<usize> = (0..args.len()).collect();
        let to_passed = if let Callee::Value(target) = callee
            && let ExprKind::Local(local) = &frame.expr(*target)?.kind
        {
            frame.passed.get(local).cloned()
        } else {
            None
        };
        if let Some(f) = to_passed {
            // The call that passed the function crossed the types of its
            // parameters.
            let crossing = Crossing {
                declared: &[],
                shapes: &[],
                ty_args: &[],
                to: None,
            };
            let Some(values) = self.arguments(frame, args, &order, &crossing)? else {
                return Ok(None);
            };
            let args: Vec<(String, Ty, Flow)> = values
                .into_iter()
                .zip(args)
                .map(|((v, t), &a)| (v, t, self.flow(frame, a)))
                .collect();
            return self.apply(&f, &args, false);
        }
        // A computed callee is evaluated before the arguments (§5.15.1).
        if let Callee::Value(target) = callee
            && local_fn_of(frame, *target)?.is_none()
            && self.expr(frame, *target)?.is_none()
        {
            return Ok(None);
        }
        let Some(values) = self.arguments(frame, args, &order, &crossing)? else {
            return Ok(None);
        };
        match callee {
            Callee::Fn { def, .. } => {
                // A call that `@std_call_site` redirects checks the written
                // function's clauses on the arguments written (D-2787).
                self.at(Check::Requires(id));
                if let Some(site) = frame.body.call_sites.iter().find(|s| s.call == id) {
                    let written = self
                        .program
                        .fn_sig(site.written)
                        .map_or(0, |sig| sig.params.len());
                    let args = values.get(..written).unwrap_or(&values);
                    self.precondition(site.written, &ty_args, args, span);
                }
                self.call_named(*def, &ty_args, &values, ty, span)
            }
            Callee::Ctor { ctor, .. } => {
                let fields: Vec<String> = values.into_iter().map(|(v, _)| v).collect();
                let value = self.ctor_value(ty, *ctor, &fields)?;
                self.at(Check::Construction(id));
                self.construction(*ctor, ty, &value, &fields, span)?;
                Ok(Some(value))
            }
            Callee::Value(target) => {
                let local = if let ExprKind::Local(l) | ExprKind::SelfRef { local: l } =
                    &frame.expr(*target)?.kind
                {
                    Some(*l)
                } else {
                    None
                };
                if let Some(local_fn) = local_fn_of(frame, *target)? {
                    self.at(Check::Requires(id));
                    return self.call_local(frame, local_fn, &values, ty, span);
                }
                let flow = self.flow(frame, *target);
                self.at(Check::Requires(id));
                let result = self.call_value(&flow, &values, ty, span)?;
                // What a closure of this body returns, its body says (D-3052).
                if let Some(result) = &result
                    && let Some(closure) = local.and_then(|l| frame.closures.get(&l)).cloned()
                    && let Some(term) = self.closed(&closure, &values)
                {
                    self.fact(&eq(result, &term));
                }
                Ok(result)
            }
            Callee::Iface { .. } | Callee::Dyn { .. } => {
                self.interface_call(frame, id, callee, &values, ty, span)
            }
            // A kind of callee added since.
            _ => self.unknown("result", ty).map(Some),
        }
    }

    /// A call through a function value that accepts `flow`: proves the refined
    /// aliases that the value's type is written with, and knows nothing of the
    /// result (D-2546).
    fn call_value(
        &mut self,
        flow: &Flow,
        values: &[(String, Ty)],
        ty: Ty,
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        if self.def_depth > 0 {
            return Err(Unsupported("a call through a function value".to_owned()));
        }
        if *flow == Flow::Unknown {
            self.obligation(
                Kind::Precondition,
                Err(Unsupported(
                    "the refined aliases of this function value's parameters are not known"
                        .to_owned(),
                )),
                span,
                format!("a call in `{}` may break a refined parameter", self.short()),
                "the value called here may check its arguments".to_owned(),
            );
        }
        if let Flow::Known(Some(Refine::Fn(params))) = flow {
            // A call through a value of a refined function type
            // proves its arguments (D-2546).
            for (shape, (value, arg_ty)) in params.iter().zip(values) {
                let Some(shape) = shape.as_ref().and_then(Refine::check_part) else {
                    continue;
                };
                let goal = self.holds(&shape, value, *arg_ty, &[]);
                let text = self.refine_text(&shape);
                self.obligation(
                    Kind::Precondition,
                    goal.clone(),
                    span,
                    format!(
                        "a call in `{}` may break a refined parameter: {text}",
                        self.short()
                    ),
                    "this argument may not meet it".to_owned(),
                );
                if let Ok(goal) = goal {
                    self.assume(goal);
                }
            }
        }
        self.unknown("result", ty).map(Some)
    }

    /// The values of `args`, evaluated in `order`, with their types, and the
    /// obligations of the function values in them where they cross the types
    /// of `crossing`. `None` when one never produces a value.
    fn arguments(
        &mut self,
        frame: &mut Frame<'p>,
        args: &[ExprId],
        order: &[usize],
        crossing: &Crossing<'_>,
    ) -> Result<Option<Vec<(String, Ty)>>, Unsupported> {
        self.arguments_passing(frame, args, order, crossing, None)
    }

    /// As [`Self::arguments`]; with `passed`, the call of a modelled function
    /// (D-2545): an argument whose declared type is a function type goes
    /// there, and is evaluated where the model calls it.
    fn arguments_passing(
        &mut self,
        frame: &mut Frame<'p>,
        args: &[ExprId],
        order: &[usize],
        crossing: &Crossing<'_>,
        mut passed: Option<&mut Vec<Option<Rc<Passed<'p>>>>>,
    ) -> Result<Option<Vec<(String, Ty)>>, Unsupported> {
        let mut values = vec![(String::new(), Ty::ERROR); args.len()];
        let mut flows = vec![Flow::Known(None); args.len()];
        let mut proved = vec![None; args.len()];
        for &i in order {
            let Some(&arg) = args.get(i) else {
                continue;
            };
            if let Some(slot) = passed.as_deref_mut().and_then(|p| p.get_mut(i))
                && let Some(&declared) = crossing.declared.get(i)
                && matches!(self.program.kind(declared), TyKind::Fn { .. })
            {
                let given = if self.def_depth == 0 {
                    self.closure_flows(crossing, i, flows.get(..i).unwrap_or_default())
                } else {
                    None
                };
                if let Some(slot) = proved.get_mut(i) {
                    slot.clone_from(&given);
                }
                let Some(f) = self.passed(frame, arg, given)? else {
                    return Ok(None);
                };
                *slot = Some(f);
                let arg_ty = self.ty_of(frame, arg)?;
                if let Some(value) = values.get_mut(i) {
                    value.1 = arg_ty;
                }
                let flow = self.flow(frame, arg);
                if let Some(slot) = flows.get_mut(i) {
                    *slot = flow;
                }
                continue;
            }
            if self.def_depth == 0 && flows::written_function(frame.body, arg) {
                self.crossing = self.closure_flows(crossing, i, flows.get(..i).unwrap_or_default());
                if let Some(slot) = proved.get_mut(i) {
                    slot.clone_from(&self.crossing);
                }
            }
            let value = self.expr(frame, arg)?;
            self.crossing = None;
            let Some(value) = value else {
                return Ok(None);
            };
            let arg_ty = self.ty_of(frame, arg)?;
            if let Some(slot) = values.get_mut(i) {
                *slot = (value, arg_ty);
            }
            let flow = self.flow(frame, arg);
            if let Some(slot) = flows.get_mut(i) {
                *slot = flow;
            }
        }
        // The model proves what the functions passed to it get, unless that
        // holds functions in turn.
        let skip: Vec<bool> = (0..args.len())
            .map(|i| {
                passed
                    .as_deref()
                    .is_some_and(|p| p.get(i).is_some_and(Option::is_some))
                    && values
                        .get(i)
                        .is_some_and(|&(_, ty)| !self.passes_functions(ty))
            })
            .collect();
        self.cross(frame, crossing, args, &flows, &proved, &skip);
        Ok(Some(values))
    }

    /// The value of a field that a record update of a value of `ty` writes,
    /// with the obligation of a function value in it.
    fn updated_field(
        &mut self,
        frame: &mut Frame<'p>,
        field: &'p thir::UpdateField,
        ty: Ty,
    ) -> Result<Option<String>, Unsupported> {
        // The type whose field it is, at the end of the path, with the field of
        // each of its constructors.
        let step = field.steps().last().unwrap_or_default();
        let declared: Vec<Ty> = step
            .first()
            .and_then(|&(ctor, index)| {
                let at = usize::try_from(index).ok()?;
                field_tys(self.program, ctor).get(at).copied()
            })
            .into_iter()
            .collect();
        let ty_args = if field.inner.is_empty() {
            type_args(self.program, ty)
        } else {
            Vec::new()
        };
        let to = type_of(self.program, ty).filter(|_| field.inner.is_empty());
        let mut places: Vec<Option<Refine>> = Vec::new();
        for &(ctor, index) in step {
            let place = flows::field_shape(self.program, ctor, index);
            if !places.contains(&place) {
                places.push(place);
            }
        }
        let args = [field.value];
        if let [_] = places.as_slice() {
            let crossing = Crossing {
                declared: &declared,
                shapes: &places,
                ty_args: &ty_args,
                to,
            };
            let values = self.arguments(frame, &args, &[0], &crossing)?;
            return Ok(values.and_then(|v| v.into_iter().next()).map(|(v, _)| v));
        }
        // The constructors write the field's function type with other refined
        // aliases, and the value goes to any of them: it is proved without what
        // one of them says, and then crosses each (D-3058).
        let plain = Crossing {
            declared: &declared,
            shapes: &[],
            ty_args: &ty_args,
            to,
        };
        let values = self.arguments(frame, &args, &[0], &plain)?;
        let flow = self.flow(frame, field.value);
        let proved = flows::written_function(frame.body, field.value)
            .then(|| self.closure_flows(&plain, 0, &[]))
            .flatten();
        let (flows, proved) = ([flow], [proved]);
        for place in places.into_iter().flatten() {
            let crossing = Crossing {
                shapes: &[Some(place)],
                ..plain
            };
            self.cross(frame, &crossing, &args, &flows, &proved, &[]);
        }
        Ok(values.and_then(|v| v.into_iter().next()).map(|(v, _)| v))
    }

    /// The types that `callee` declares for `args`, the refined aliases
    /// written in them, and its type arguments, for a call of type `ty`.
    fn callee_types(
        &self,
        frame: &Frame<'p>,
        callee: &Callee,
        args: &[ExprId],
        ty: Ty,
    ) -> (Vec<Ty>, Vec<Option<Refine>>, Vec<Ty>) {
        let program = self.program;
        let contract_shapes = |contract: &Contract| -> Vec<Option<Refine>> {
            contract
                .params
                .iter()
                .map(|p| p.as_ref().map(|r| r.shape.clone()))
                .collect()
        };
        match callee {
            Callee::Fn { def, ty_args, .. } => (
                program
                    .fn_sig(*def)
                    .map_or_else(Vec::new, |sig| sig.params.iter().map(|p| p.ty).collect()),
                program
                    .requires_of(*def)
                    .map_or_else(Vec::new, |(_, contract)| contract_shapes(contract)),
                ty_args
                    .iter()
                    .map(|&t| subst(program, t, &frame.subst))
                    .collect(),
            ),
            Callee::Ctor { ctor, .. } => (
                field_tys(program, *ctor),
                flows::field_shapes(program, *ctor),
                type_args(program, ty),
            ),
            // A function value's parameters, an interface's and a kind of
            // callee added since: the arguments' own types.
            Callee::Value(target) => {
                let declared = args
                    .iter()
                    .map(|&a| self.ty_of(frame, a).unwrap_or(Ty::ERROR))
                    .collect();
                let local_fn = match frame.body.expr(*target).map(|e| &e.kind) {
                    Some(ExprKind::Local(l) | ExprKind::SelfRef { local: l }) => {
                        frame.local_fns.get(l)
                    }
                    _ => None,
                };
                let shapes = match local_fn {
                    Some(local_fn) => local_fn.contract.map_or_else(Vec::new, contract_shapes),
                    None => match self.flow(frame, *target) {
                        Flow::Known(Some(Refine::Fn(params))) => params.to_vec(),
                        Flow::Known(_) | Flow::Unknown => Vec::new(),
                    },
                };
                (declared, shapes, Vec::new())
            }
            Callee::Iface { .. } | Callee::Dyn { .. } | _ => (
                args.iter()
                    .map(|&a| self.ty_of(frame, a).unwrap_or(Ty::ERROR))
                    .collect(),
                Vec::new(),
                Vec::new(),
            ),
        }
    }

    /// A call of the top-level function `def` with `args`: proves its
    /// precondition, then reads its result as a value that meets its
    /// postcondition (D-2345, D-2346).
    fn call_named(
        &mut self,
        def: DefId,
        ty_args: &[Ty],
        args: &[(String, Ty)],
        ret: Ty,
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        let program = self.program;
        let arg_terms: Vec<String> = args.iter().map(|(v, _)| v.clone()).collect();
        let name = program.short_name(def);
        let outside = !self.facts_of.verified.contains(&def.module);
        self.precondition(def, ty_args, args, span);
        self.termination(def, &arg_terms, ty_args, span);
        // A function that takes functions has its model only where they are
        // written (D-2545).
        let model = self.model(def).filter(|_| !self.is_higher_order(def));
        if outside && model.is_none() {
            self.assume_no_overflow(def);
        }
        if model != Some(Model::Body) {
            self.compares(def, ty_args, span);
        }
        if ret == Ty::NEVER {
            return Ok(None);
        }
        let mut value = None;
        if let Some(model) = model {
            if model == Model::Body {
                // At the first level the body is a definition, as that of any
                // function (D-2351); where its value is needed it states what
                // it needs, at each call (D-2935, D-3000).
                if self.def_depth == 0 && self.needs_value() {
                    let Some(term) = self.read_body(def, ty_args, args, &[], &[], span)? else {
                        return Ok(None);
                    };
                    value = Some(term);
                }
            } else {
                value = self.model_value(model, args, ret, span)?;
            }
        }
        let result = if let Some(term) = value {
            if self.def_depth == 0 && term.starts_with('(') {
                self.bind(name, ret, term)?
            } else {
                term
            }
        } else if let Some(f) = self.paired_fn(def, ty_args)? {
            let term = app(&f, &arg_terms);
            if self.def_depth == 0 {
                self.bind(name, ret, term)?
            } else {
                term
            }
        } else if program.is_logical(def) {
            match self.logic_fn(def, ty_args) {
                Ok(f) => {
                    let term = app(&f, &arg_terms);
                    if self.def_depth == 0 {
                        // The precondition is on the path by now.
                        let term = match self.inside.get(&f) {
                            Some(inside) => app(inside, &arg_terms),
                            None => term,
                        };
                        self.bind(name, ret, term)?
                    } else {
                        term
                    }
                }
                Err(why) if self.def_depth > 0 => return Err(why),
                Err(_) => self.constant(name, ret)?,
            }
        } else if self.def_depth > 0 {
            return Err(Unsupported(format!(
                "`{name}` is not a function of its arguments"
            )));
        } else {
            self.constant(name, ret)?
        };
        if self.def_depth == 0
            && let Some(Model::Facts(facts)) = model
        {
            self.model_facts(facts, args, &result, ret)?;
        }
        if self.def_depth == 0 {
            let mark = self.mark();
            // The result of a definition meets its type where the call
            // returns, which only the path knows.
            self.of_language(&result, ret);
            if let Some(pred) = self.valid_pred(ret) {
                self.meets_type(&app(&pred, std::slice::from_ref(&result)), ret);
            }
            let known = self.mark();
            self.assume_ensures(def, ty_args, &arg_terms, &result, ret);
            if outside {
                self.promise_exists(mark, known, def, ret, span);
            }
            self.kept_by_induction(def, ty_args, args, &result, ret);
        }
        Ok(Some(result))
    }

    /// Where the value of a call of `def`, a function of std, is needed, the
    /// obligation that it neither compares nor hashes a function value or a
    /// handle (D-3058). A body that is read states it at its own `==`.
    fn compares(&mut self, def: DefId, ty_args: &[Ty], span: Span) {
        let program = self.program;
        if self.def_depth > 0
            || !self.needs_value()
            || !program.is_std(def)
            || self.facts_of.is_verified(def.module)
            || !compared(program, def, ty_args)
        {
            return;
        }
        let name = program.path(def);
        self.obligation(
            Kind::Equality,
            Err(Unsupported(format!(
                "`{name}` compares or hashes values that may hold a function value or a handle"
            ))),
            span,
            format!(
                "`{name}` in `{}` may compare or hash a function value or a handle",
                self.short()
            ),
            "the values that it compares are given here".to_owned(),
        );
    }

    /// Proves the precondition of `def` at a call with `args`, then assumes
    /// it.
    fn precondition(&mut self, def: DefId, ty_args: &[Ty], args: &[(String, Ty)], span: Span) {
        let barred = std::mem::take(&mut self.barred);
        let program = self.program;
        let arg_terms: Vec<String> = args.iter().map(|(v, _)| v.clone()).collect();
        let name = program.short_name(def);
        let first = self.pending.len();
        if let Some((body, contract)) = program.requires_of(def) {
            self.rely(Condition::Requires(def));
            for (i, refined) in contract.params.iter().enumerate() {
                let Some(refined) = refined else {
                    continue;
                };
                let Some(shape) = refined.shape.check_part() else {
                    continue;
                };
                let Some((value, arg_ty)) = args.get(i) else {
                    continue;
                };
                let goal = self.holds(&shape, value, *arg_ty, &[]);
                let text = self.refine_text(&shape);
                self.obligation(
                    Kind::Precondition,
                    goal.clone(),
                    span,
                    format!(
                        "a precondition of `{name}` may fail: `{}` is {text}",
                        refined.root
                    ),
                    "this call may break it".to_owned(),
                );
                if let Ok(goal) = goal {
                    self.assume(goal);
                }
            }
            for clause in &contract.requires {
                if barred {
                    break;
                }
                let goal = self.clause(body, &arg_terms, ty_args, None, clause.cond);
                let text = body
                    .expr(clause.cond)
                    .map_or_else(String::new, |e| program.source(e.span));
                self.obligation(
                    Kind::Precondition,
                    goal.clone(),
                    span,
                    format!("a precondition of `{name}` may fail: `{text}`"),
                    "this call may break it".to_owned(),
                );
                if let Ok(goal) = goal {
                    self.assume(goal);
                }
            }
        }
        // Std's functions panic on their own where a clause of theirs is
        // broken, however deep in checks they run (D-2957).
        if program.is_std(def) && self.clause.as_ref().is_some_and(|c| !c.measure) {
            for stated in self.pending.iter_mut().skip(first) {
                stated.unchecked = false;
            }
        }
    }

    /// Assumes the postcondition of `def` of `result`.
    fn assume_ensures(
        &mut self,
        def: DefId,
        ty_args: &[Ty],
        args: &[String],
        result: &str,
        ret: Ty,
    ) {
        let program = self.program;
        let Some((body, contract)) = program.ensures_of(def) else {
            return;
        };
        let mut facts = Vec::new();
        if let Some(refined) = &contract.ret
            && let Some(shape) = refined.shape.check_part()
            && let Ok(holds) = self.holds(&shape, result, ret, &[])
        {
            facts.push(holds);
        }
        for clause in &contract.ensures {
            if let Ok(holds) = self.clause(
                body,
                args,
                ty_args,
                Some((&clause.pat, result, ret)),
                clause.cond,
            ) {
                facts.push(holds);
            }
        }
        // What the functions in the result call their arguments with is assumed
        // too, by who calls them (D-3022).
        let ret = contract.ret.as_ref();
        let used = !facts.is_empty() || ret.is_some_and(|r| r.shape.takes_functions());
        for holds in facts {
            self.promise(&holds);
        }
        if used {
            self.rests_on_contract(def);
        }
    }

    /// Records for the report that a proof took the contract of `def`, when
    /// nothing proves it: the function is not verified, or an `@external`
    /// stands for its body on a target that the proof is for. The proof of the
    /// body then says nothing of what runs there, and that build keeps the
    /// checks of the result (D-2904, D-3059).
    fn rests_on_contract(&mut self, def: DefId) {
        let program = self.program;
        let path = program.path(def);
        if !self.facts_of.is_verified(def.module) {
            self.assumed.insert(format!("`{path}`"));
            return;
        }
        let foreign = program.fn_def(def).map_or((false, false), |f| {
            (f.native_external.is_some(), f.js_external.is_some())
        });
        let (native, js) = match self.level {
            Level::First => foreign,
            Level::Strict(Target::Native) => (foreign.0, false),
            Level::Strict(Target::Js) => (false, foreign.1),
        };
        let on = match (native, js) {
            (false, false) => return,
            (true, false) => "on native",
            (false, true) => "on js",
            (true, true) => "on native and js",
        };
        self.assumed.insert(format!("`{path}` {on}"));
    }

    /// The obligation, never proved, that the recursion ends although
    /// `name`, a function of it, goes where the prover does not see its calls.
    fn given_away(&mut self, name: &str, span: Span) {
        self.obligation(
            Kind::Termination,
            Err(Unsupported(
                "what gets the function may call it with any argument".to_owned(),
            )),
            span,
            format!(
                "the recursion of `{}` may not end: `{name}` is used as a value here",
                self.short()
            ),
            "no measure is compared for its calls".to_owned(),
        );
    }

    /// [`Self::given_away`] for the top-level function `def`, when it is in
    /// the proved function's recursion group and that has a measure.
    fn handed(&mut self, def: DefId, span: Span) {
        if self.facts_of.same_group(def, self.function) && !matches!(self.measure, Measure::Absent)
        {
            self.given_away(self.program.short_name(def), span);
        }
    }

    /// At a call of `def` in the proved function's recursion group, the
    /// obligation that the measure decreases (D-2351, D-2543). A call that
    /// has no measure to be compared with is not proved to end (D-2961).
    fn termination(&mut self, def: DefId, args: &[String], ty_args: &[Ty], span: Span) {
        if self.def_depth > 0 || !self.facts_of.same_group(def, self.function) {
            return;
        }
        let before = self.measure.clone();
        if matches!(before, Measure::Absent) {
            return;
        }
        let program = self.program;
        let callee = program.requires_of(def);
        let Some((body, Some(measure))) = callee.map(|(b, c)| (b, c.decreases)) else {
            self.obligation(
                Kind::Termination,
                Err(Unsupported("the callee has no measure".to_owned())),
                span,
                format!(
                    "`{}` is in a recursion group with `{}`, which has no `decreases` clause",
                    program.short_name(def),
                    self.short()
                ),
                "each function of the group needs a measure".to_owned(),
            );
            return;
        };
        let after = self
            .clause(body, args, ty_args, None, measure)
            .and_then(|term| {
                let ty = body.expr(measure).map_or(Ty::INT, |e| e.ty);
                self.components(&term, ty)
            });
        self.decreases(self.short(), &before, after, span);
    }

    /// The obligation that the measure `after` of a call of the recursion of
    /// `name` is smaller than `before`.
    fn decreases(
        &mut self,
        name: &str,
        before: &Measure,
        after: Result<Vec<String>, Unsupported>,
        span: Span,
    ) {
        let before = match before {
            Measure::Absent => return,
            Measure::Known(terms) => Ok(terms),
            Measure::Missing(why) => Err(Unsupported((*why).to_owned())),
        };
        let goal = before.and_then(|before| {
            let after = after?;
            let mut options = Vec::new();
            for (i, (new, old)) in after.iter().zip(before).enumerate() {
                let mut parts: Vec<String> = after
                    .iter()
                    .zip(before)
                    .take(i)
                    .map(|(n, o)| eq(n, o))
                    .collect();
                parts.push(format!("(>= {new} 0)"));
                parts.push(format!("(< {new} {old})"));
                options.push(and(&parts));
            }
            Ok(or(&options))
        });
        self.obligation(
            Kind::Termination,
            goal,
            span,
            format!("the measure of `{name}` may not decrease at this call"),
            "this call may not make the measure smaller, or may make it negative".to_owned(),
        );
    }

    /// The `Int` components of a measure, a tuple compared from its first
    /// field (D-2543).
    fn components(&mut self, term: &str, ty: Ty) -> Result<Vec<String>, Unsupported> {
        match self.sorts.kind(ty)? {
            SortKind::Int { .. } => Ok(vec![term.to_owned()]),
            SortKind::Adt(ctors) if matches!(self.program.kind(ty), TyKind::Tuple(_)) => {
                let fields = ctors.into_iter().next().map_or_else(Vec::new, |c| c.fields);
                let mut out = Vec::new();
                for field in fields {
                    out.extend(
                        self.components(&app(&field.selector, &[term.to_owned()]), field.ty)?,
                    );
                }
                Ok(out)
            }
            SortKind::Adt(_)
            | SortKind::Bool
            | SortKind::Str
            | SortKind::Float { .. }
            | SortKind::Seq(_)
            | SortKind::Opaque => Err(Unsupported(
                "a measure that is not an `Int` or a tuple of them".to_owned(),
            )),
        }
    }

    /// The measure `expr` of the proved function at its entry.
    fn measure_terms(
        &mut self,
        frame: &mut Frame<'p>,
        expr: ExprId,
    ) -> Result<Vec<String>, Unsupported> {
        let Some(term) = self.in_clause(frame, expr, true)? else {
            return Err(Unsupported("a measure that panics".to_owned()));
        };
        let ty = self.ty_of(frame, expr)?;
        self.components(&term, ty)
    }

    /// The obligation that a call of the local function `local` with the
    /// measure `after` decreases it, inside the function itself.
    fn local_decreases(
        &mut self,
        frame: &Frame<'p>,
        local: LocalId,
        after: Result<Vec<String>, Unsupported>,
        span: Span,
    ) {
        if let Some(before) = self.local_measures.get(&local).cloned() {
            let name = frame
                .body
                .local(local)
                .map_or("?", |l| self.program.text(l.name));
            self.decreases(name, &before, after, span);
        }
    }

    /// A call of a local function: proves its precondition and assumes its
    /// postcondition, as for a top-level function.
    fn call_local(
        &mut self,
        frame: &Frame<'p>,
        local_fn: LocalFn<'p>,
        args: &[(String, Ty)],
        ty: Ty,
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        if self.def_depth > 0 {
            return Err(Unsupported(
                "a call of a local function in a contract".to_owned(),
            ));
        }
        let barred = std::mem::take(&mut self.barred);
        let Some(contract) = local_fn.contract else {
            return self.unknown("result", ty).map(Some);
        };
        self.rely(Condition::Local(local_fn.local));
        let mut inner = frame.clone();
        let path = self.pc.len();
        self.def_depth = self.def_depth.saturating_add(1);
        self.lets.push(Vec::new());
        let scope = self.lets.len();
        let mut goals = Vec::new();
        let mut bound = Ok(());
        for (param, (value, arg_ty)) in local_fn.params.iter().zip(args) {
            bound = bound.and_then(|()| self.bind_pat(&mut inner, &param.pat, value, *arg_ty));
        }
        for (i, refined) in contract.params.iter().enumerate() {
            if let (Some(refined), Some((value, arg_ty))) = (refined, args.get(i))
                && let Some(shape) = refined.shape.check_part()
            {
                let text = self.refine_text(&shape);
                goals.push((self.holds(&shape, value, *arg_ty, &[]), text, refined.span));
            }
        }
        for clause in &contract.requires {
            if barred {
                break;
            }
            let goal = bound
                .clone()
                .and_then(|()| self.expr(&mut inner, clause.cond))
                .and_then(|v| v.ok_or_else(|| Unsupported("a clause that panics".to_owned())));
            let span = inner.expr(clause.cond).map_or(span, |e| e.span);
            goals.push((goal, self.program.source(span), span));
        }
        let after = contract.decreases.map(|measure| {
            let ty = inner.expr(measure)?.ty;
            bound.clone()?;
            let term = self.expr(&mut inner, measure)?;
            Ok((term, ty))
        });
        let lets = self.close_lets(scope);
        self.def_depth = self.def_depth.saturating_sub(1);
        self.pc.truncate(path);
        for (goal, text, _) in goals {
            let goal = goal.map(|g| Self::wrap(&lets, g));
            self.obligation(
                Kind::Precondition,
                goal.clone(),
                span,
                format!("a precondition of a local function may fail: `{text}`"),
                "this call may break it".to_owned(),
            );
            if let Ok(goal) = goal {
                self.assume(goal);
            }
        }
        if let Some(after) = after {
            let after = after.and_then(|(term, ty)| {
                let term = term.ok_or_else(|| Unsupported("a measure that panics".to_owned()))?;
                self.components(&Self::wrap(&lets, term), ty)
            });
            self.local_decreases(frame, local_fn.local, after, span);
        }
        self.local_result(frame, &local_fn, contract, args, ty)
            .map(Some)
    }

    /// What a call of a local function with the contract `contract` gives: an
    /// unknown value that meets the postcondition, with the parameters bound
    /// again.
    fn local_result(
        &mut self,
        frame: &Frame<'p>,
        local_fn: &LocalFn<'p>,
        contract: &'p Contract,
        args: &[(String, Ty)],
        ty: Ty,
    ) -> Result<String, Unsupported> {
        let result = self.constant("result", ty)?;
        let path = self.pc.len();
        self.def_depth = self.def_depth.saturating_add(1);
        self.lets.push(Vec::new());
        let scope = self.lets.len();
        let mut facts = Vec::new();
        let mut inner = frame.clone();
        let mut bound = Ok(());
        for (param, (value, arg_ty)) in local_fn.params.iter().zip(args) {
            bound = bound.and_then(|()| self.bind_pat(&mut inner, &param.pat, value, *arg_ty));
        }
        if bound.is_ok() {
            if let Some(refined) = &contract.ret
                && let Some(shape) = refined.shape.check_part()
                && let Ok(holds) = self.holds(&shape, &result, ty, &[])
            {
                facts.push(holds);
            }
            for clause in &contract.ensures {
                let scope_inner = self.lets_scope();
                let holds = self
                    .bind_pat(&mut inner, &clause.pat, &result, ty)
                    .and_then(|()| self.expr(&mut inner, clause.cond));
                let clause_lets = self.end_lets_scope(scope_inner);
                if let Ok(Some(holds)) = holds {
                    facts.push(Self::wrap(&clause_lets, holds));
                }
            }
        }
        let lets = self.close_lets(scope);
        self.def_depth = self.def_depth.saturating_sub(1);
        self.pc.truncate(path);
        for holds in facts {
            self.promise(&Self::wrap(&lets, holds));
        }
        Ok(result)
    }

    /// Evaluates the condition `cond` of `body`, a contract's or a check's,
    /// as a closed term, with `body`'s parameters bound to `args` and
    /// `bind`'s pattern to its value.
    fn clause(
        &mut self,
        body: &'p Body,
        args: &[String],
        ty_args: &[Ty],
        bind: Option<(&'p Pat, &str, Ty)>,
        cond: ExprId,
    ) -> Result<String, Unsupported> {
        let mut frame = Frame::new(body);
        frame.subst = ty_args.to_vec();
        for (&local, arg) in body.params.iter().zip(args) {
            frame.env.insert(local, arg.clone());
        }
        self.closed_term(|encoder| {
            if let Some((pat, value, ty)) = bind {
                encoder.bind_pat(&mut frame, pat, value, ty)?;
            }
            encoder.expr(&mut frame, cond)
        })
    }

    /// The closed term that `term` evaluates to: without constants and
    /// obligations, its bindings around it. What a term that cannot be stated
    /// left behind, such as the path of a `case` arm, goes (D-2941).
    fn closed_term(
        &mut self,
        term: impl FnOnce(&mut Self) -> Result<Option<String>, Unsupported>,
    ) -> Result<String, Unsupported> {
        let path = self.pc.len();
        self.def_depth = self.def_depth.saturating_add(1);
        self.lets.push(Vec::new());
        let scope = self.lets.len();
        let result = term(self);
        let lets = self.close_lets(scope);
        self.def_depth = self.def_depth.saturating_sub(1);
        self.pc.truncate(path);
        match result? {
            Some(value) => Ok(Self::wrap(&lets, value)),
            None => Err(Unsupported("a condition that panics".to_owned())),
        }
    }

    /// The function `def` as a symbol of the logic: its definition when it
    /// is in a verified module and terminates (D-2351), and an unknown
    /// function of its arguments otherwise.
    #[expect(
        clippy::too_many_lines,
        reason = "the definition and its fallback in one place"
    )]
    fn logic_fn(&mut self, def: DefId, ty_args: &[Ty]) -> Result<String, Unsupported> {
        let program = self.program;
        let path = self.logic_name(def, ty_args);
        let name = sym(&path);
        match self.logic.get(&name) {
            Some(Logic::Done) => return Ok(name),
            // Recursion: the definition being stated calls itself.
            Some(Logic::Defining)
                if self.defining.last().is_some_and(|(_, last)| *last == name) =>
            {
                return Ok(name);
            }
            // Mutual recursion outside the verified modules: the
            // functions on the way are left unknown.
            Some(Logic::Defining) => {
                return Err(Unsupported(format!("`{path}` is mutually recursive")));
            }
            None => {
                // A function may call itself at larger and larger types, each
                // of which would be a definition of its own (D-3094).
                let around = self.defining.iter().filter(|(of, _)| *of == def).count();
                if around >= MAX_INSTANCES {
                    return Err(Unsupported(format!(
                        "`{}` calls itself with other type arguments each time",
                        program.path(def)
                    )));
                }
            }
        }
        let sig = program
            .fn_sig(def)
            .ok_or_else(|| Unsupported(format!("no signature of `{path}`")))?;
        let params: Vec<Ty> = sig
            .params
            .iter()
            .map(|p| subst(program, p.ty, ty_args))
            .collect();
        let ret = subst(program, sig.ret, ty_args);
        let mut sorts = Vec::new();
        for &param in &params {
            sorts.push(self.sorts.sort(param)?);
        }
        let ret_sort = self.sorts.sort(ret)?;
        // A function of a verified module terminates when its recursion
        // is structural or its measure is proved, which is settled before the
        // rest is stated (D-2961); one outside them, std's
        // included, only when it does not call itself or its recursion is
        // structural (D-2351, D-2845).
        let verified = self.facts_of.verified.contains(&def.module);
        // Where a run is what shows that the recursion ends, the definition
        // holds for the arguments that a run can have.
        let ends = self.facts_of.defined.get(&def).copied();
        let mut ranges = Vec::new();
        if ends == Some(Ends::Runs) {
            for &param in &params {
                // The runs that were proved to end have no value that only the
                // solver has (D-3030).
                if self.sorts.holds_extra(param) || !self.plainly_valid(param, &mut Vec::new()) {
                    return self.opaque(name, &sorts, &ret_sort);
                }
                ranges.push(self.valid_pred(param));
            }
        }
        let recursive = self.facts_of.recursive(program, def);
        let terminates = if verified {
            !recursive || self.facts_of.structural.contains(&def) || ends.is_some()
        } else {
            self.facts_of.ends_by_shape(program, def)
        };
        let definable = self.facts_of.is_alone(def) && terminates;
        if definable && let Some(body) = program.fn_def(def).and_then(|f| f.body.as_ref()) {
            self.logic.insert(name.clone(), Logic::Defining);
            self.defining.push((def, name.clone()));
            let formals: Vec<String> = (0..params.len())
                .map(|i| sym(&format!("{path}.{i}")))
                .collect();
            let mut frame = Frame::new(body);
            frame.subst = ty_args.to_vec();
            for (&local, formal) in body.params.iter().zip(&formals) {
                frame.env.insert(local, formal.clone());
            }
            let value = match body.expr(body.value).map(|e| &e.kind) {
                Some(ExprKind::Contracted { body: inner, .. }) => *inner,
                _ => body.value,
            };
            let result = self.closed_term(|encoder| encoder.expr(&mut frame, value));
            self.defining.pop();
            // Outside its precondition a function is defined by nothing:
            // its body there may not terminate, and an equation such as
            // f(x) = f(x) + 1 would contradict every fact.
            let domain = self
                .domain(def, &formals, ty_args, &params)
                .map(|requires| {
                    let mut parts: Vec<String> = ranges
                        .iter()
                        .zip(&formals)
                        .filter_map(|(pred, formal)| {
                            Some(app(pred.as_ref()?, std::slice::from_ref(formal)))
                        })
                        .collect();
                    if requires != "true" || parts.is_empty() {
                        parts.push(requires);
                    }
                    and(&parts)
                });
            if let (Ok(mut term), Ok(domain)) = (result, domain) {
                let formals_text: Vec<String> = formals
                    .iter()
                    .zip(&sorts)
                    .map(|(f, s)| format!("({f} {s})"))
                    .collect();
                if domain != "true" {
                    let outside = sym(&format!("{path}.outside"));
                    self.decls.push(format!(
                        "(declare-fun {outside} ({}) {ret_sort})",
                        sorts.join(" ")
                    ));
                    // A quantifier in the condition of a definition keeps the
                    // solver busy at each call, so a call that met the
                    // precondition reads the definition without it.
                    if !recursive && domain.contains("(forall ") {
                        let inside = sym(&format!("{path}.inside"));
                        self.decls.push(format!(
                            "(define-fun {inside} ({}) {ret_sort} {term})",
                            formals_text.join(" "),
                        ));
                        term = app(&inside, &formals);
                        self.inside.insert(name.clone(), inside);
                    }
                    term = ite(&domain, &term, &app(&outside, &formals));
                }
                let keyword = if recursive {
                    "define-fun-rec"
                } else {
                    "define-fun"
                };
                self.decls.push(format!(
                    "({keyword} {name} ({}) {ret_sort} {term})",
                    formals_text.join(" "),
                ));
                self.logic.insert(name.clone(), Logic::Done);
                return Ok(name);
            }
            self.logic.remove(&name);
        }
        self.opaque(name, &sorts, &ret_sort)
    }

    /// The logic function `name` of values of `sorts`, of which nothing is
    /// known but that equal arguments give equal results.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "what a definition that cannot be stated falls back to"
    )]
    fn opaque(
        &mut self,
        name: String,
        sorts: &[String],
        ret_sort: &str,
    ) -> Result<String, Unsupported> {
        if sorts.is_empty() {
            self.decls
                .push(format!("(declare-const {name} {ret_sort})"));
        } else {
            self.decls.push(format!(
                "(declare-fun {name} ({}) {ret_sort})",
                sorts.join(" ")
            ));
        }
        self.logic.insert(name.clone(), Logic::Done);
        Ok(name)
    }

    /// The name of `def` with `ty_args` in the logic, before it is quoted.
    fn logic_name(&self, def: DefId, ty_args: &[Ty]) -> String {
        let path = self.program.path(def);
        if ty_args.is_empty() {
            return path;
        }
        let args: Vec<String> = ty_args.iter().map(|&t| self.sorts.display(t)).collect();
        format!("{path}<{}>", args.join(", "))
    }

    /// The precondition of `def` over `formals`, as a closed term.
    fn domain(
        &mut self,
        def: DefId,
        formals: &[String],
        ty_args: &[Ty],
        params: &[Ty],
    ) -> Result<String, Unsupported> {
        let Some((body, contract)) = self.program.requires_of(def) else {
            return Ok("true".to_owned());
        };
        let mut parts = Vec::new();
        for ((refined, formal), &ty) in contract.params.iter().zip(formals).zip(params) {
            if let Some(shape) = refined.as_ref().and_then(|r| r.shape.check_part()) {
                parts.push(self.holds(&shape, formal, ty, &[])?);
            }
        }
        for clause in &contract.requires {
            parts.push(self.clause(body, formals, ty_args, None, clause.cond)?);
        }
        Ok(and(&parts))
    }

    /// The constant `def`: its value when the encoding can state it, and an
    /// unknown value of its type otherwise.
    fn constant_ref(&mut self, def: DefId, ty: Ty) -> Result<String, Unsupported> {
        let program = self.program;
        let name = sym(&program.path(def));
        if self.logic.contains_key(&name) {
            return Ok(name);
        }
        let sort = self.sorts.sort(ty)?;
        let body = program
            .input
            .bodies(def.module)
            .and_then(|m| m.consts.iter().find(|c| c.def == def))
            .map(|c| &c.body);
        // The compiler computed the value, and what depends on the order of a
        // `Map` or a `Set` may come out otherwise when the program does
        // (D-3005).
        if let Some(body) = body
            && !order::depends(program, body)
        {
            self.logic.insert(name.clone(), Logic::Defining);
            let mut frame = Frame::new(body);
            if let Ok(term) = self.closed_term(|encoder| encoder.expr(&mut frame, body.value)) {
                self.decls
                    .push(format!("(define-fun {name} () {sort} {term})"));
                self.logic.insert(name.clone(), Logic::Done);
                return Ok(name);
            }
        }
        self.decls.push(format!("(declare-const {name} {sort})"));
        self.logic.insert(name.clone(), Logic::Done);
        // A constant has its value before the program runs.
        if let Some(pred) = self.valid_pred(ty) {
            self.facts
                .push(Fact::always(app(&pred, std::slice::from_ref(&name))));
        }
        Ok(name)
    }

    /// A function by name used as a value of type `ty`: the `requires` clauses
    /// of one are proved for its calls ([`Self::checked_value`], D-2956). A
    /// function with refined parameters alone cannot be one outside a refined
    /// function type in a verified module (D-2553).
    fn fn_value(
        &mut self,
        frame: &Frame<'p>,
        def: DefId,
        ty_args: &[Ty],
        ty: Ty,
        span: Span,
    ) -> Result<(), Unsupported> {
        let contract = self.program.requires_of(def).map(|(_, c)| c);
        if self.def_depth == 0 && contract.is_some_and(|c| !c.requires.is_empty()) {
            let ty_args: Vec<Ty> = ty_args
                .iter()
                .map(|&t| subst(self.program, t, &frame.subst))
                .collect();
            let crossing = self.crossing.take();
            return self.checked_value(def, &ty_args, ty, crossing.as_deref(), span);
        }
        self.contract_value(self.program.short_name(def), contract, span);
        Ok(())
    }

    /// The rules for the value of the function `name` with the contract
    /// `contract`, a local function's included: one with `requires` clauses
    /// cannot be a value in a verified module (D-2350), nor one with refined
    /// parameters outside a refined function type (D-2553).
    fn contract_value(&mut self, name: &str, contract: Option<&Contract>, span: Span) {
        let Some(contract) = contract else {
            return;
        };
        // Each refined parameter needs a place that says something of it, which
        // is then proved to be enough ([`Self::cross_one`]). What the place says
        // of another parameter is of no use to it (D-3023).
        let given = self.crossing.take().unwrap_or_default();
        let unsaid = contract.params.iter().enumerate().any(|(i, refined)| {
            let says = matches!(
                given.get(i),
                Some(Flow::Known(Some(shape))) if shape.checks_value()
            );
            refined.as_ref().is_some_and(|r| r.shape.checks_value()) && !says
        });
        if !contract.requires.is_empty() {
            self.requires_value(name, Some(contract), span);
        } else if unsaid {
            self.rule(
                span,
                format!(
                    "`{name}` has refined parameters, so a verified module can use it as a value only \
                     where it crosses a function type with the same refined aliases"
                ),
                "used as a value here".to_owned(),
            );
        }
    }

    /// The rule for a local function with a `requires` clause, wherever it is
    /// used as a value: not even a function whose model proves the arguments
    /// takes one (D-2350, D-2958).
    fn requires_value(&mut self, name: &str, contract: Option<&Contract>, span: Span) {
        if models::has_requires(contract) {
            self.rule(
                span,
                format!("`{name}` has a `requires` clause, so a verified module cannot use it as a value"),
                "used as a value here".to_owned(),
            );
        }
    }

    /// A closure: its body is proved where it is written, for every
    /// argument of its parameter types, or for the arguments that meet the
    /// refined function type it crosses (D-2350, D-2546).
    fn closure(
        &mut self,
        frame: &Frame<'p>,
        id: ExprId,
        params: &'p [thir::Param],
        body: ExprId,
        crossing: Option<&[Flow]>,
    ) -> Result<(), Unsupported> {
        if self.def_depth > 0 {
            return Err(Unsupported("a closure in a contract".to_owned()));
        }
        let mut inner = frame.clone();
        let save = self.pc.len();
        let entered = self.constant("enter", Ty::BOOL)?;
        let measures = self.hide_measures();
        let args = self.args.len();
        self.args.push(entered.clone());
        self.enter(entered);
        self.closure_depth = self.closure_depth.saturating_add(1);
        let result = self.closure_body(&mut inner, id, params, body, crossing);
        self.closure_depth = self.closure_depth.saturating_sub(1);
        self.args.truncate(args);
        self.pc.truncate(save);
        (self.measure, self.local_measures) = measures;
        result
    }

    fn closure_body(
        &mut self,
        frame: &mut Frame<'p>,
        closure: ExprId,
        params: &'p [thir::Param],
        body: ExprId,
        crossing: Option<&[Flow]>,
    ) -> Result<(), Unsupported> {
        for (i, param) in params.iter().enumerate() {
            let ty = subst(self.program, param.pat.ty, &frame.subst);
            let value = self.constant("arg", ty)?;
            self.args.push(value.clone());
            let given = crossing
                .and_then(|c| c.get(i))
                .cloned()
                .unwrap_or(Flow::Known(None));
            self.closure_param(frame, (closure, i), param, (&value, ty), &given, false)?;
        }
        self.expr(frame, body)?;
        Ok(())
    }

    /// Binds the parameter `param` of a closure to `value`, a value of `ty` that
    /// holds what `given` says, and proves its refined alias. `proved` says
    /// that the caller proves it, of every value that gets there.
    fn closure_param(
        &mut self,
        frame: &mut Frame<'p>,
        (closure, at): (ExprId, usize),
        param: &'p thir::Param,
        (value, ty): (&str, Ty),
        given: &Flow,
        proved: bool,
    ) -> Result<(), Unsupported> {
        // A written type says what the parameter holds, and wraps it;
        // otherwise it holds what the closure is called with.
        let flow = match &param.refine {
            Some(refined) if refined.shape.wraps_functions() => {
                Flow::Known(Some(refined.shape.clone()))
            }
            _ => given.clone(),
        };
        self.bind_flows(frame, &param.pat, &flow);
        if let Flow::Known(Some(shape)) = given
            && let Some(shape) = shape.check_part()
            && let Ok(holds) = self.holds(&shape, value, ty, &[])
        {
            self.assume(holds);
        }
        if let Some(refined) = &param.refine
            && let Some(shape) = refined.shape.check_part()
        {
            let index = u32::try_from(at).unwrap_or(u32::MAX);
            self.at(Check::Param { closure, index });
            let goal = self.holds(&shape, value, ty, &[]);
            let text = self.refine_text(&shape);
            if !proved {
                self.obligation(
                    Kind::Assertion,
                    goal.clone(),
                    refined.span,
                    format!(
                        "a closure's parameter in `{}` may not meet its type: {text}",
                        self.short()
                    ),
                    "an argument may not meet this type".to_owned(),
                );
            }
            if let Ok(goal) = goal {
                self.assume(goal);
            }
        }
        self.bind_pat(frame, &param.pat, value, ty)
    }

    /// The rule for a recursive local function that a condition runs: one
    /// written in a clause or named there, and one of a function that a
    /// condition calls. Its `ensures` clauses are proved of the calls that
    /// return, so where nothing says that they do, they may be false (D-3057).
    fn local_ends(
        &mut self,
        frame: &Frame<'p>,
        local: LocalId,
        params: &[thir::Param],
        inner: ExprId,
        span: Span,
    ) {
        // What a body of std that is read in place of a call does is std's.
        if self.def_depth > 0 || self.inlined.is_some() {
            return;
        }
        let body = frame.body;
        let measured = matches!(
            body.expr(inner).map(|e| &e.kind),
            Some(ExprKind::Contracted { contract, .. }) if contract.decreases.is_some()
        );
        let in_condition = || {
            self.facts_of.in_contracts.contains(&self.function)
                || evaluated(body, &locals::clauses(body, true)).contains(&inner)
        };
        if measured
            || locals::ends_by_shape(self.program, body, local, params, inner)
            || !in_condition()
        {
            return;
        }
        let name = body.local(local).map_or("?", |l| self.program.text(l.name));
        self.rule(
            span,
            format!(
                "`{name}` runs in a contract, so it must terminate, and its recursion needs a \
                 `decreases` clause"
            ),
            "a recursive local function without a measure".to_owned(),
        );
    }

    /// A local function: its body is proved where it is written, as a
    /// top-level function's, and its calls prove its precondition.
    fn local_fn(
        &mut self,
        frame: &mut Frame<'p>,
        local: LocalId,
        params: &'p [thir::Param],
        body: ExprId,
    ) -> Result<(), Unsupported> {
        if self.def_depth > 0 {
            return Err(Unsupported("a local function in a contract".to_owned()));
        }
        let (inner_body, contract) = if let ExprKind::Contracted {
            body: inner,
            contract,
        } = &frame.expr(body)?.kind
        {
            (*inner, Some(contract))
        } else {
            (body, None)
        };
        frame.local_fns.insert(
            local,
            LocalFn {
                local,
                params,
                contract: contract.map(|c| &**c),
            },
        );
        let mut inner = frame.clone();
        let save = self.pc.len();
        let entered = self.constant("enter", Ty::BOOL)?;
        let measures = self.hide_measures();
        let args = self.args.len();
        self.args.push(entered.clone());
        self.enter(entered);
        self.closure_depth = self.closure_depth.saturating_add(1);
        let result = (|| -> Result<(), Unsupported> {
            let mut values = Vec::with_capacity(params.len());
            for (i, param) in params.iter().enumerate() {
                let ty = subst(self.program, param.pat.ty, &inner.subst);
                let value = self.constant("arg", ty)?;
                self.args.push(value.clone());
                let shape = contract.and_then(|c| param_shape(c, i));
                self.bind_flows(&mut inner, &param.pat, &Flow::Known(shape));
                self.bind_pat(&mut inner, &param.pat, &value, ty)?;
                values.push((value, ty));
            }
            if let Some(contract) = contract {
                let mark = self.mark();
                self.enter_contract(&mut inner, &values, contract, Some(local))?;
                let info = inner.body.local(local);
                let name = info.map_or("the function", |i| self.program.text(i.name));
                let tys: Vec<Ty> = values.iter().map(|&(_, ty)| ty).collect();
                let span = info.map_or(inner.expr(body)?.span, |i| i.span);
                let vacuity = self.arguments_exist(name, Some(contract), &tys, Some(mark), span);
                if let Some(result) = self.expr(&mut inner, inner_body)? {
                    let ret = inner.expr(inner_body)?.ty;
                    self.returned(&inner, inner_body, contract);
                    self.leave_contract(&mut inner, body, contract, &result, ret)?;
                }
                self.covered(vacuity);
            } else if self.expr(&mut inner, inner_body)?.is_some() {
                let flow = self.flow(&inner, inner_body);
                self.cross_one(&inner, inner_body, &flow, None, &Flow::Known(None));
            }
            Ok(())
        })();
        self.closure_depth = self.closure_depth.saturating_sub(1);
        self.args.truncate(args);
        self.pc.truncate(save);
        (self.measure, self.local_measures) = measures;
        result
    }

    /// The term that says `value`, a value of `ty`, meets the refined
    /// aliases of `shape` (D-2524, D-2527).
    fn holds(
        &mut self,
        shape: &Refine,
        value: &str,
        ty: Ty,
        _args: &[Ty],
    ) -> Result<String, Unsupported> {
        self.holds_at(shape, value, ty, 0)
    }

    #[expect(clippy::too_many_lines, reason = "one arm per kind of shape")]
    fn holds_at(
        &mut self,
        shape: &Refine,
        value: &str,
        ty: Ty,
        depth: u32,
    ) -> Result<String, Unsupported> {
        if depth > 8 {
            return Err(Unsupported(
                "a refined alias deep inside a recursive type".to_owned(),
            ));
        }
        let deeper = depth.saturating_add(1);
        let program = self.program;
        match shape {
            Refine::Param(_) | Refine::Fn(_) => Ok("true".to_owned()),
            Refine::Check { alias, inner } => {
                self.rely(Condition::Alias(*alias));
                let mut parts = Vec::new();
                if let Some(inner) = inner
                    && inner.checks_value()
                {
                    parts.push(self.holds_at(inner, value, ty, deeper)?);
                }
                if let Some((body, contract)) = program.alias_check(*alias)
                    && let Some(clause) = contract.ensures.first()
                {
                    let args = if let Some(ItemSig::Alias(alias_def)) =
                        program.item(*alias).map(|i| &i.sig)
                    {
                        let mut out = vec![None; alias_def.generics.params.len()];
                        match_ty(program, alias_def.target, ty, &mut out);
                        out.into_iter().map(|t| t.unwrap_or(Ty::ERROR)).collect()
                    } else {
                        Vec::new()
                    };
                    parts.push(self.clause(
                        body,
                        &[value.to_owned()],
                        &args,
                        Some((&clause.pat, value, ty)),
                        clause.cond,
                    )?);
                }
                Ok(and(&parts))
            }
            Refine::List(inner) => {
                if !inner.checks_value() {
                    return Ok("true".to_owned());
                }
                let elem = type_args(program, ty).first().copied().unwrap_or(Ty::ERROR);
                self.fresh = self.fresh.saturating_add(1);
                let i = sym(&format!("i!{}", self.fresh));
                let at = format!("(seq.nth {value} {i})");
                let body = self.holds_at(inner, &at, elem, deeper)?;
                Ok(format!(
                    "(forall (({i} Int)) (=> (and (<= 0 {i}) (< {i} (seq.len {value}))) {body}))"
                ))
            }
            Refine::Set(inner) => {
                if !inner.checks_value() {
                    return Ok("true".to_owned());
                }
                self.contents_hold(
                    ty,
                    value,
                    |encoder, x, ty| encoder.holds_at(inner, x, ty, deeper),
                    |_, _, _| Ok("true".to_owned()),
                )
            }
            Refine::Map {
                key,
                value: written,
            } => {
                if !shape.checks_value() {
                    return Ok("true".to_owned());
                }
                let part = |shape: &Option<Box<Refine>>| shape.clone().filter(|s| s.checks_value());
                let (key, written) = (part(key), part(written));
                self.contents_hold(
                    ty,
                    value,
                    |encoder, k, ty| {
                        key.map_or_else(
                            || Ok("true".to_owned()),
                            |shape| encoder.holds_at(&shape, k, ty, deeper),
                        )
                    },
                    |encoder, v, ty| {
                        written.map_or_else(
                            || Ok("true".to_owned()),
                            |shape| encoder.holds_at(&shape, v, ty, deeper),
                        )
                    },
                )
            }
            Refine::Tuple(elems) => {
                let SortKind::Adt(ctors) = self.sorts.kind(ty)? else {
                    return Err(Unsupported("a tuple shape of another type".to_owned()));
                };
                let fields = ctors.into_iter().next().map_or_else(Vec::new, |c| c.fields);
                let mut parts = Vec::new();
                for (elem, field) in elems.iter().zip(fields) {
                    if let Some(elem) = elem
                        && elem.checks_value()
                    {
                        let part = app(&field.selector, &[value.to_owned()]);
                        parts.push(self.holds_at(elem, &part, field.ty, deeper)?);
                    }
                }
                Ok(and(&parts))
            }
            Refine::Named { def, args } => {
                if !shape.checks_value() {
                    return Ok("true".to_owned());
                }
                let is_adt = |d: DefId| !program.ctors(d).is_empty();
                let mut parts = Vec::new();
                for ctor in program.ctors(*def) {
                    let Some(ItemSig::Ctor(sig)) = program.item(ctor).map(|i| &i.sig) else {
                        continue;
                    };
                    let declared: Vec<Ty> = match &sig.fields {
                        cheby_iface::CtorFields::Unit => Vec::new(),
                        cheby_iface::CtorFields::Positional(tys) => tys.to_vec(),
                        cheby_iface::CtorFields::Named(fields) => {
                            fields.iter().map(|&(_, t)| t).collect()
                        }
                    };
                    let sort = self.sorts.ctor(ty, ctor)?;
                    let mut inside = Vec::new();
                    for (field_ty, field) in declared.into_iter().zip(&sort.fields) {
                        let Some(field_shape) =
                            Refine::of_ty(program.types(), field_ty, args, &is_adt)
                        else {
                            continue;
                        };
                        if !field_shape.checks_value() {
                            continue;
                        }
                        let part = app(&field.selector, &[value.to_owned()]);
                        inside.push(self.holds_at(&field_shape, &part, field.ty, deeper)?);
                    }
                    if !inside.is_empty() {
                        let test = self.tester(ty, ctor, value)?;
                        parts.push(implies(&test, &and(&inside)));
                    }
                }
                Ok(and(&parts))
            }
        }
    }

    /// The name of `ty` in a message: a named type without arguments by its
    /// name alone.
    fn type_name(&self, ty: Ty) -> String {
        if let TyKind::Named { def, args } = self.program.kind(ty)
            && args.is_empty()
        {
            return self.program.short_name(*def).to_owned();
        }
        self.sorts.display(ty)
    }

    /// The refined aliases of `shape`, for a message.
    fn refine_text(&self, shape: &Refine) -> String {
        let program = self.program;
        let mut names: Vec<String> = Vec::new();
        shape.walk(&mut |part| {
            if let Refine::Check { alias, .. } = part {
                let name = program.short_name(*alias);
                let condition =
                    if let Some(ItemSig::Alias(def)) = program.item(*alias).map(|i| &i.sig) {
                        def.refinement.as_ref()
                    } else {
                        None
                    };
                let text = condition.map_or_else(
                    || format!("`{name}`"),
                    |r| {
                        format!(
                            "`{name}` (`{}`)",
                            r.text.strip_prefix("where ").unwrap_or(&r.text)
                        )
                    },
                );
                if !names.contains(&text) {
                    names.push(text);
                }
            }
        });
        names.join(", ")
    }

    /// The invariant of the type `ty`, for a message.
    fn invariant_text(&self, ty: Ty) -> String {
        let program = self.program;
        let TyKind::Named { def, .. } = program.kind(ty) else {
            return String::new();
        };
        let Some(ItemSig::Type(t)) = program.item(*def).map(|i| &i.sig) else {
            return String::new();
        };
        t.invariant.as_ref().map_or_else(String::new, |i| {
            format!("`{}`", i.text.strip_prefix("invariant ").unwrap_or(&i.text))
        })
    }
}

/// The refined aliases of parameter `i` of `contract`.
fn param_shape(contract: &Contract, i: usize) -> Option<Refine> {
    let refined = contract.params.get(i)?.as_ref()?;
    Some(refined.shape.clone())
}

/// The type arguments of `ty`, a named type; none for another type.
fn type_args(program: &Program<'_>, ty: Ty) -> Vec<Ty> {
    if let TyKind::Named { args, .. } = program.kind(ty) {
        args.to_vec()
    } else {
        Vec::new()
    }
}

/// Fills `out` with the types that `pattern`'s type parameters stand for in
/// `actual`.
fn match_ty(program: &Program<'_>, pattern: Ty, actual: Ty, out: &mut [Option<Ty>]) {
    match (program.kind(pattern), program.kind(actual)) {
        (TyKind::Param(p), _) => {
            if let Some(slot) = usize::try_from(p.as_u32())
                .ok()
                .and_then(|i| out.get_mut(i))
            {
                *slot = Some(actual);
            }
        }
        (TyKind::Named { args: a, .. }, TyKind::Named { args: b, .. })
        | (TyKind::Tuple(a), TyKind::Tuple(b)) => {
            for (&x, &y) in a.iter().zip(b.iter()) {
                match_ty(program, x, y, out);
            }
        }
        (TyKind::Fn { params: a, ret: r }, TyKind::Fn { params: b, ret: s }) => {
            for (&x, &y) in a.iter().zip(b.iter()) {
                match_ty(program, x, y, out);
            }
            match_ty(program, *r, *s, out);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Strongly connected components group mutual recursion.
    #[test]
    fn components_group_mutual_recursion() {
        let mut groups = components(&[vec![1], vec![0], vec![2], vec![]]);
        for group in &mut groups {
            group.sort_unstable();
        }
        groups.sort();
        assert_eq!(groups, vec![vec![0, 1], vec![2], vec![3]]);
    }

    /// A recursion ends when some order of the parameters shrinks at each
    /// call, and not when each call shrinks another one (D-2889).
    #[test]
    fn a_structural_recursion_has_an_order() {
        use Change::{Any, Same, Smaller};
        let ends =
            |calls: &[[Change; 2]]| lexicographic(calls.iter().map(|c| c.to_vec()).collect(), 2);
        assert!(ends(&[[Any, Smaller], [Same, Smaller]]));
        assert!(ends(&[[Smaller, Any], [Same, Smaller]]));
        assert!(ends(&[[Same, Smaller], [Smaller, Any]]));
        assert!(!ends(&[[Smaller, Any], [Any, Smaller]]));
        assert!(!ends(&[[Same, Same]]));
    }
}
