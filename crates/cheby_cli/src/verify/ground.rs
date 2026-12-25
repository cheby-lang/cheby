//! A question without quantifiers, asked before the one that has them
//! (§13.14.6, D-3085).
//!
//! That every element of a list meets a condition is a quantifier over the
//! list's indexes, and a function that a contract calls is defined for every
//! argument. Z3 finds the few cases that a proof needs by trying, and beside
//! its procedure for sequences it often finds none within its limit: that the
//! rest of a list of `Natural`s holds `Natural`s took 10,000,000 steps and no
//! answer. The cases can be named instead:
//!
//! - A quantifier becomes a `Bool` constant. When it is false there is an
//!   index that breaks the condition, which gets a name, the *witness*. A
//!   quantifier with several variables, or with a pattern, is a law of a type
//!   and stays.
//! - An index of one list is one of the lists that it is made from: index `i`
//!   of `rest` is index `i + 1` of the list that `rest` is taken from, and
//!   index `i` of `[x, ..xs]` is `x` or index `i - 1` of `xs`. So the
//!   witnesses, and the indexes that the query writes, are followed through
//!   `seq.extract`, `seq.++` and `ite`, and each quantifier over a list is
//!   stated for the indexes that reach it.
//! - A call of a recursive function equals its body, for the calls that the
//!   query writes and those that their bodies make.
//!
//! What a proof needs of sequences is then written out, so the solver takes
//! `seq.nth` and the others for functions that it knows nothing of. That is
//! what makes it quick: with its procedure for sequences the same questions
//! take up to a hundred times the steps.
//!
//! What it proves is proved. Take any model of the first query. Give each new
//! constant the truth of its quantifier, and each witness an index that breaks
//! it, or any value when there is none. Every assertion here is then true: it
//! is one of the first query with equals put for equals, a case of a
//! quantifier, a case of a definition, or a law of sequences that holds for
//! all values, whose guard says where. So when these contradict each other, the
//! first query has no model either. No other answer says anything, since a case
//! that is not named may be the one that matters. `tests/ground.rs` states the
//! questions of random definitions with concrete lists, where a law that does
//! not hold would contradict them.

use std::collections::VecDeque;
use std::fmt::Write as _;

use rustc_hash::{FxHashMap, FxHashSet};

use super::smt::{self, Sexp};

// By its path, so that `tests/ground.rs` finds it too.
#[path = "ground/terms.rs"]
mod terms;

use terms::{Id, Node, Terms};

/// The steps of the solver that the question gets: a proof by it takes some
/// thousands, and one that does not come soon does not come.
const STEPS: &str = "1000000";

/// Without the procedure for sequences: all that a question needs of them is
/// stated in it.
const THEORY: &str = "(set-option :smt.string_solver empty)";

/// How often the body of a recursive function is put for a call in the body
/// that was put for a call.
const LEVELS: usize = 2;

/// The most facts, so that a query that names many lists stays small.
const FACTS: usize = 600;

/// The deepest term that is read.
const DEPTH: usize = 300;

/// The most terms that are read, each as often as a function's body or a
/// `let` puts it in.
const READ: usize = 200_000;

/// The most indexes of one list that are followed.
const INDEXES: usize = 24;

/// How often an index is followed to a place further on in a longer list. A
/// recursive function that puts an element before its own result, or does not,
/// would go on for ever.
const CLIMBS: usize = 2;

/// The most characters of the question.
const LENGTH: usize = 1 << 20;

/// The question without quantifiers for `query`: `None` when it has nothing
/// that this file states in another way, or too much of it.
#[must_use]
pub(crate) fn stated(query: &str) -> Option<String> {
    if query.len() > LENGTH || !(query.contains("seq.") || query.contains("(define-fun")) {
        return None;
    }
    let mut ground = Ground::default();
    ground.read(query)?;
    ground.expand()?;
    if ground.quantifiers.is_empty() && ground.unfolded.is_empty() {
        return None;
    }
    ground.write()
}

/// The parameters and the body of a function of the query.
#[derive(Clone, Debug)]
struct Definition {
    params: Vec<String>,
    body: Sexp,
    /// Whether its result is a list.
    is_list: bool,
}

/// A quantifier with one variable, by the constant that stands for it.
#[derive(Clone, Copy, Debug)]
struct Quantifier {
    name: Id,
    var: Id,
    body: Id,
}

/// An index that matters for some list.
#[derive(Clone, Copy, Debug)]
struct Index {
    id: Id,
    /// How often it was moved on in a longer list.
    climbs: usize,
}

#[derive(Default)]
struct Ground {
    terms: Terms,
    /// How many terms were read.
    read: usize,
    /// The lines that stay: options and declarations, in order.
    head: Vec<String>,
    /// The assertions of the question, in order.
    facts: Vec<Id>,
    stated: FxHashSet<Id>,
    /// What waits to be stated, with the number of bodies it came through.
    waiting: Vec<(Id, usize)>,
    macros: FxHashMap<String, Definition>,
    recursive: FxHashMap<String, Definition>,
    /// The constants, by the order of their declarations.
    constants: FxHashMap<String, usize>,
    /// The constants that stand for a part of a list, or for another one.
    aliases: FxHashMap<String, Id>,
    /// What the query says a constant is, and the body of a call.
    equals: FxHashMap<Id, Id>,
    quantifiers: Vec<Quantifier>,
    /// The constant for each quantifier.
    named: FxHashMap<Id, Id>,
    /// The quantifiers that speak of the elements of a list.
    over: FxHashMap<Id, Vec<usize>>,
    /// The indexes that reached a list, in order.
    indexes: FxHashMap<Id, Vec<Index>>,
    /// The lists that a list is a part of, and the constants that equal it.
    wholes: FxHashMap<Id, Vec<Id>>,
    linked: FxHashSet<Id>,
    /// The indexes of a list that have to be followed, with the level of their
    /// fact.
    follow: VecDeque<(Id, Index, usize)>,
    unfolded: FxHashSet<Id>,
    /// The number of bodies that a call came through.
    levels: FxHashMap<Id, usize>,
}

impl Ground {
    /// Reads the query: `None` for a form that this file does not know.
    fn read(&mut self, query: &str) -> Option<()> {
        let mut asserted = Vec::new();
        let mut lists = Vec::new();
        for line in query.lines().filter(|line| !line.starts_with(';')) {
            for item in smt::parse(line) {
                let Sexp::List(parts) = item else {
                    return None;
                };
                match (parts.first().and_then(Sexp::atom)?, parts.as_slice()) {
                    ("get-value" | "check-sat" | "get-info", _) => {}
                    ("assert", [_, formula]) => asserted.push(formula.clone()),
                    ("declare-const", [_, Sexp::Atom(name), sort]) => {
                        if is_list(sort) {
                            lists.push(self.terms.atom(&terms::symbol(name)));
                        }
                        self.constants.insert(name.clone(), self.constants.len());
                        self.head.push(line.to_owned());
                    }
                    _ => self.declare(line, &parts)?,
                }
            }
        }
        for formula in &asserted {
            let id = self.define(formula)?;
            self.note_calls(id, 0);
            self.waiting.push((id, 0));
        }
        for name in lists {
            self.link(name);
        }
        // The last one waiting is taken first.
        self.waiting.reverse();
        Some(())
    }

    /// A line of the query that is no assertion.
    fn declare(&mut self, line: &str, parts: &[Sexp]) -> Option<()> {
        match (parts.first().and_then(Sexp::atom)?, parts) {
            ("set-option", [_, Sexp::Atom(name), _]) if name == ":rlimit" => {
                self.head.push(format!("(set-option :rlimit {STEPS})"));
                self.head.push(THEORY.to_owned());
            }
            // The prelude's functions, which are about numbers.
            ("define-fun", [_, Sexp::Atom(name), ..]) if name.starts_with("cheby.") => {
                self.head.push(line.to_owned());
            }
            ("define-fun", [_, Sexp::Atom(name), params, ret, body]) => {
                let definition = definition(params, ret, body)?;
                self.macros.insert(name.clone(), definition);
            }
            ("define-fun-rec", [_, Sexp::Atom(name), params, ret, body]) => {
                self.function(name, params, ret, body)?;
            }
            ("define-funs-rec", [_, Sexp::List(names), Sexp::List(bodies)]) => {
                for (name, body) in names.iter().zip(bodies) {
                    let Sexp::List(name) = name else {
                        return None;
                    };
                    let [Sexp::Atom(name), params, ret] = name.as_slice() else {
                        return None;
                    };
                    self.function(name, params, ret, body)?;
                }
            }
            ("set-option" | "declare-fun" | "declare-datatypes" | "declare-sort", _) => {
                self.head.push(line.to_owned());
            }
            _ => return None,
        }
        Some(())
    }

    /// The assertion `formula`. An equation of a constant with a term that
    /// names only earlier ones is its definition, and none is in a circle.
    fn define(&mut self, formula: &Sexp) -> Option<Id> {
        let outside = Scope::of(Vec::new(), 0);
        if let Sexp::List(items) = formula
            && let [Sexp::Atom(eq), Sexp::Atom(name), value] = items.as_slice()
            && eq == "="
            && let Some(&at) = self.constants.get(name)
            && !self.names_later(value, at)
            && !self.aliases.contains_key(name)
        {
            let value = self.elaborate(value, &outside, 0)?;
            let id = self.terms.atom(&terms::symbol(name));
            self.equals.entry(id).or_insert(value);
            if self.terms.is_part(value) {
                self.aliases.insert(name.clone(), value);
            }
            return Some(self.terms.app("=", &[id, value]));
        }
        self.elaborate(formula, &outside, 0)
    }

    /// Whether `term` names the constant at `at` or a later one.
    fn names_later(&self, term: &Sexp, at: usize) -> bool {
        match term {
            Sexp::Atom(name) => self.constants.get(name).is_some_and(|&of| of >= at),
            Sexp::Str(_) => false,
            Sexp::List(items) => items.iter().any(|item| self.names_later(item, at)),
        }
    }

    /// A recursive function, which the question declares without its body.
    fn function(&mut self, name: &str, params: &Sexp, ret: &Sexp, body: &Sexp) -> Option<()> {
        let Sexp::List(list) = params else {
            return None;
        };
        let mut sorts = Vec::new();
        for param in list {
            let Sexp::List(param) = param else {
                return None;
            };
            sorts.push(terms::text(param.get(1)?));
        }
        self.head.push(format!(
            "(declare-fun {} ({}) {})",
            terms::symbol(name),
            sorts.join(" "),
            terms::text(ret)
        ));
        self.recursive
            .insert(name.to_owned(), definition(params, ret, body)?);
        Some(())
    }

    /// `term` with its `let`s and the calls of functions that are not
    /// recursive replaced by what they stand for.
    ///
    /// A variable is named by the number of quantifiers around its own, so
    /// that a condition written twice is one term. None is captured: a term
    /// that is put in further down names only variables of the quantifiers
    /// around the place it comes from, and those further down have others.
    fn elaborate(&mut self, term: &Sexp, scope: &Scope<'_>, depth: usize) -> Option<Id> {
        self.read = self.read.saturating_add(1);
        // Deeper terms than any contract's would use up the stack.
        if depth > DEPTH || self.read > READ {
            return None;
        }
        let deeper = depth.saturating_add(1);
        let items = match term {
            Sexp::Atom(name) => {
                if let Some(id) = scope.get(name) {
                    return Some(id);
                }
                if let Some(Definition { params, body, .. }) = self.macros.get(name).cloned() {
                    let scope = Scope::of(Vec::new(), scope.binders);
                    return params
                        .is_empty()
                        .then(|| self.elaborate(&body, &scope, deeper))
                        .flatten();
                }
                if let Some(&id) = self.aliases.get(name) {
                    return Some(id);
                }
                return Some(self.terms.atom(&terms::symbol(name)));
            }
            Sexp::Str(_) => return Some(self.terms.atom(&terms::text(term))),
            Sexp::List(items) => items,
        };
        match (items.first().and_then(Sexp::atom), items.as_slice()) {
            // A sort or an indexed name, which holds no term.
            (Some("_" | "as"), _) => Some(self.terms.atom(&terms::text(term))),
            (Some("let"), [_, Sexp::List(bindings), body]) => {
                let mut names = Vec::new();
                for binding in bindings {
                    let Sexp::List(binding) = binding else {
                        return None;
                    };
                    let [Sexp::Atom(name), value] = binding.as_slice() else {
                        return None;
                    };
                    names.push((name.clone(), self.elaborate(value, scope, deeper)?));
                }
                let scope = scope.with(names, 0);
                self.elaborate(body, &scope, deeper)
            }
            (Some("forall"), [_, Sexp::List(binders), body]) => {
                let mut names = Vec::new();
                let mut vars = Vec::new();
                for (at, binder) in binders.iter().enumerate() {
                    let Sexp::List(binder) = binder else {
                        return None;
                    };
                    let [Sexp::Atom(name), sort] = binder.as_slice() else {
                        return None;
                    };
                    let var = self.terms.variable(scope.binders.saturating_add(at));
                    names.push((name.clone(), var));
                    vars.push((var, terms::text(sort)));
                }
                let scope = scope.with(names, binders.len());
                let body = self.elaborate(body, &scope, deeper)?;
                Some(self.terms.forall(vars, body))
            }
            // The other binders of SMT-LIB, which no query writes.
            (Some("exists" | "lambda" | "match" | "choice"), _) => None,
            (Some(name), [_, args @ ..]) if self.macros.contains_key(name) => {
                let Definition { params, body, .. } = self.macros.get(name).cloned()?;
                if params.len() != args.len() {
                    return None;
                }
                let mut names = Vec::new();
                for (param, arg) in params.into_iter().zip(args) {
                    names.push((param, self.elaborate(arg, scope, deeper)?));
                }
                let scope = Scope::of(names, scope.binders);
                self.elaborate(&body, &scope, deeper)
            }
            _ => {
                let mut ids = Vec::new();
                for item in items {
                    ids.push(self.elaborate(item, scope, deeper)?);
                }
                Some(self.terms.list(ids))
            }
        }
    }

    /// States what waits, and what that makes known, until nothing is left or
    /// the question is long enough.
    fn expand(&mut self) -> Option<()> {
        loop {
            if let Some((id, level)) = self.waiting.pop() {
                let id = self.without_quantifiers(id, level)?;
                if self.stated.insert(id) {
                    self.facts.push(id);
                }
                self.look_at(id, level)?;
            } else if let Some((list, index, level)) = self.follow.pop_front() {
                // In the order they came, so that no index goes far and uses up
                // the room before each has gone a step.
                self.follow_index(list, index, level);
            } else {
                return Some(());
            }
        }
    }

    /// Whether there is room for one more fact.
    fn has_room(&self) -> bool {
        self.facts.len().saturating_add(self.waiting.len()) < FACTS
    }

    fn wait(&mut self, id: Id, level: usize) {
        if self.has_room() && !self.stated.contains(&id) && self.terms.name(id) != Some("true") {
            // Before the rest, so that near facts come before far ones.
            self.waiting.insert(0, (id, level));
        }
    }

    /// `id` with a constant for each quantifier that names no variable of
    /// another. One with several variables is a law of a type, and stays.
    fn without_quantifiers(&mut self, id: Id, level: usize) -> Option<Id> {
        let mut done: FxHashMap<Id, Id> = FxHashMap::default();
        for part in self.terms.parts(id) {
            let new = match &self.terms.node(part).clone() {
                Node::Forall(vars, body) => match vars.as_slice() {
                    [(var, sort)] if self.terms.is_ground(part) => {
                        self.name(part, *var, sort, *body, level)
                    }
                    _ => part,
                },
                Node::List(items) => {
                    let items: Option<Vec<Id>> =
                        items.iter().map(|item| done.get(item).copied()).collect();
                    self.terms.list(items?)
                }
                Node::Atom(_) | Node::Var(_) => part,
            };
            done.insert(part, new);
        }
        done.get(&id).copied()
    }

    /// The constant for the quantifier `id`, with what makes it one: a false
    /// one has a witness.
    fn name(&mut self, id: Id, var: Id, sort: &str, body: Id, level: usize) -> Id {
        if let Some(&name) = self.named.get(&id) {
            return name;
        }
        let at = self.quantifiers.len();
        let every = format!("|every~{at}|");
        let witness = format!("|at~{at}|");
        self.head.push(format!("(declare-const {every} Bool)"));
        self.head.push(format!("(declare-const {witness} {sort})"));
        let name = self.terms.atom(&every);
        let witness = self.terms.atom(&witness);
        self.named.insert(id, name);
        let plain = self.terms.without_patterns(body);
        self.quantifiers.push(Quantifier {
            name,
            var,
            body: plain,
        });
        let broken = self.terms.replace(plain, var, witness);
        let broken = self.terms.app("not", &[broken]);
        let fact = self.terms.app("or", &[name, broken]);
        self.waiting.push((fact, level));
        if plain != body {
            // A pattern names the cases that the solver finds without trying.
            let fact = self.terms.app("=>", &[name, id]);
            self.facts.push(fact);
        }
        for list in self.terms.lists_at(plain, var) {
            self.over.entry(list).or_default().push(at);
            for index in self.indexes.get(&list).cloned().unwrap_or_default() {
                self.case(at, index.id, level);
            }
            self.reach(
                list,
                Index {
                    id: witness,
                    climbs: 0,
                },
                level,
            );
        }
        name
    }

    /// The quantifier `at` for the index `index`.
    fn case(&mut self, at: usize, index: Id, level: usize) {
        let Some(&Quantifier { name, var, body }) = self.quantifiers.get(at) else {
            return;
        };
        let holds = self.terms.replace(body, var, index);
        let fact = self.terms.app("=>", &[name, holds]);
        self.wait(fact, level);
    }

    /// Takes the lists, the indexes and the calls of a fact.
    fn look_at(&mut self, id: Id, level: usize) -> Option<()> {
        for part in self.terms.parts(id) {
            if !self.terms.is_ground(part) {
                continue;
            }
            let Node::List(items) = self.terms.node(part) else {
                continue;
            };
            let head = items.first().and_then(|&head| self.terms.name(head));
            match (head, items.as_slice()) {
                (Some("seq.nth"), &[_, list, index]) => {
                    self.link(list);
                    self.reach(
                        list,
                        Index {
                            id: index,
                            climbs: 0,
                        },
                        level,
                    );
                }
                (Some("seq.len"), &[_, list]) => self.link(list),
                (Some("seq.extract"), _) => self.link(part),
                (Some("seq.++"), _) => {
                    self.link(part);
                    if let Some(fact) = self.terms.put_together(part) {
                        self.wait(fact, level);
                    }
                }
                (Some(name), [_, args @ ..]) => {
                    // An index brings a call further than its fact says.
                    let level = level.max(self.levels.get(&part).copied().unwrap_or(0));
                    if level < LEVELS {
                        let name = name.trim_matches('|').to_owned();
                        let args = args.to_vec();
                        self.unfold(part, &name, &args, level)?;
                    }
                }
                _ => {}
            }
        }
        Some(())
    }

    /// Notes that the calls in `id` came through `level` bodies, unless they
    /// came through fewer before.
    fn note_calls(&mut self, id: Id, level: usize) {
        for part in self.terms.parts(id) {
            let Node::List(items) = self.terms.node(part) else {
                continue;
            };
            let head = items.first().and_then(|&head| self.terms.name(head));
            if head.is_some_and(|name| self.recursive.contains_key(name.trim_matches('|'))) {
                let known = self.levels.entry(part).or_insert(level);
                *known = level.min(*known);
            }
        }
    }

    /// The call `call` of a recursive function equals its body. An argument
    /// that is known to be made in one of several ways is stated for each, so
    /// that the body says something of its parts.
    fn unfold(&mut self, call: Id, name: &str, args: &[Id], level: usize) -> Option<()> {
        if !self.recursive.contains_key(name) || !self.has_room() || !self.unfolded.insert(call) {
            return Some(());
        }
        let definition = self.recursive.get(name).cloned()?;
        if definition.params.len() != args.len() {
            return None;
        }
        let next = level.saturating_add(1);
        let ways = self.ways(args);
        for (conditions, made) in ways {
            let names = definition.params.iter().cloned().zip(made).collect();
            let scope = Scope::of(names, 0);
            let body = self.elaborate(&definition.body, &scope, 0)?;
            self.note_calls(body, next);
            let mut fact = self.terms.app("=", &[call, body]);
            if conditions.is_empty() {
                self.equals.entry(call).or_insert(body);
                if definition.is_list {
                    self.linked.remove(&call);
                    self.link(call);
                    for index in self.indexes.get(&call).cloned().unwrap_or_default() {
                        self.follow.push_back((call, index, level));
                    }
                }
            } else {
                let when = self.terms.app("and", &conditions);
                fact = self.terms.app("=>", &[when, fact]);
            }
            self.waiting.insert(0, (fact, next));
        }
        Some(())
    }

    /// `args` with each constant that is known to be a list made from others
    /// replaced by it, with the conditions of the branches that make it.
    fn ways(&mut self, args: &[Id]) -> Vec<(Vec<Id>, Vec<Id>)> {
        let mut out: Vec<(Vec<Id>, Vec<Id>)> = vec![(Vec::new(), Vec::new())];
        for &arg in args {
            let forms = self.forms(arg);
            let mut next = Vec::new();
            for (conditions, made) in &out {
                for (more, form) in &forms {
                    let mut conditions = conditions.clone();
                    conditions.extend(more);
                    let mut made = made.clone();
                    made.push(*form);
                    next.push((conditions, made));
                }
            }
            // Many ways are many facts, and the call says as much without.
            if next.len() > 4 {
                return vec![(Vec::new(), args.to_vec())];
            }
            out = next;
        }
        out
    }

    /// The forms of the list `id`, each with its condition: `id` alone when
    /// it is not known to be made from other lists.
    fn forms(&mut self, id: Id) -> Vec<(Vec<Id>, Id)> {
        let made = self.equals.get(&id).copied().unwrap_or(id);
        if self.terms.is_made(made) {
            return vec![(Vec::new(), made)];
        }
        if let Some([when, yes, no]) = self.terms.args(made, "ite")
            && (self.terms.is_made(yes) || self.terms.is_made(no))
        {
            let not = self.terms.app("not", &[when]);
            return vec![(vec![when], yes), (vec![not], no)];
        }
        vec![(Vec::new(), id)]
    }

    /// Notes which lists `list` is made from, so that an index of one of them
    /// is followed to it.
    fn link(&mut self, list: Id) {
        let mut work = vec![list];
        while let Some(whole) = work.pop() {
            if !self.linked.insert(whole) {
                continue;
            }
            for fact in self.terms.lengths(whole) {
                self.wait(fact, LEVELS);
            }
            if let Some(&made) = self.equals.get(&whole) {
                let one = self.terms.app("seq.len", &[whole]);
                let other = self.terms.read(made, "seq.len", None);
                let fact = self.terms.app("=", &[one, other]);
                self.wait(fact, LEVELS);
            }
            let mut parts = self.terms.list_parts(whole);
            parts.extend(self.equals.get(&whole));
            for part in parts {
                let wholes = self.wholes.entry(part).or_default();
                if !wholes.contains(&whole) {
                    wholes.push(whole);
                    for index in self.indexes.get(&part).cloned().unwrap_or_default() {
                        self.follow.push_back((part, index, LEVELS));
                    }
                }
                work.push(part);
            }
        }
    }

    /// Takes `index` as an index of `list` that may matter.
    fn reach(&mut self, list: Id, index: Index, level: usize) {
        let id = self.terms.sum(&[(index.id, 1)], 0);
        let index = Index { id, ..index };
        // No list has an element before its first.
        if self.terms.literal(id).is_some_and(|index| index < 0) {
            return;
        }
        let known = self.indexes.entry(list).or_default();
        if let Some(before) = known.iter_mut().find(|before| before.id == id) {
            // The way with fewer steps goes further.
            if index.climbs < before.climbs {
                before.climbs = index.climbs;
                self.follow.push_back((list, index, level));
            }
            return;
        }
        if known.len() >= INDEXES {
            return;
        }
        known.push(index);
        for at in self.over.get(&list).cloned().unwrap_or_default() {
            self.case(at, id, level);
        }
        self.follow.push_back((list, index, level));
    }

    /// Follows an index of `list` to the lists it is made from and to those
    /// that are made from it, with the law that relates the two elements.
    /// Where the index is none of the list it says nothing.
    fn follow_index(&mut self, list: Id, at: Index, level: usize) {
        let index = at.id;
        if let Some(&made) = self.equals.get(&list) {
            let one = self.terms.app("seq.nth", &[list, index]);
            let other = self.terms.read(made, "seq.nth", Some(index));
            let fact = self.terms.app("=", &[one, other]);
            self.wait(fact, level);
            self.reach(made, at, level);
        }
        if let Some([from, start, count]) = self.terms.args(list, "seq.extract") {
            let there = self.terms.sum(&[(index, 1), (start, 1)], 0);
            let zero = self.terms.atom("0");
            let end = self.terms.app("seq.len", &[from]);
            let guard = [
                self.terms.app("<=", &[zero, index]),
                self.terms.app("<", &[index, count]),
                self.terms.app("<=", &[zero, start]),
                self.terms.app("<", &[there, end]),
            ];
            self.same_element(&guard, (list, index), (from, there), level);
            self.reach(from, Index { id: there, ..at }, level);
        }
        if let Some([_, yes, no]) = self.terms.args(list, "ite") {
            self.reach(yes, at, level);
            self.reach(no, at, level);
        }
        self.follow_into_joined(list, at, level);
        self.follow_to_wholes(list, at, level);
    }

    /// Follows an index of `[x, ..xs]` to `x` and `xs`.
    fn follow_into_joined(&mut self, list: Id, at: Index, level: usize) {
        let index = at.id;
        for (part, before) in self.terms.joined(list) {
            let there = self.terms.sum(&[(index, 1), (before, -1)], 0);
            let zero = self.terms.atom("0");
            if let Some([only]) = self.terms.args(part, "seq.unit") {
                let first = [
                    self.terms.app("<=", &[zero, there]),
                    self.terms.app("<=", &[there, zero]),
                ];
                let first = self.terms.app("and", &first);
                let element = self.terms.app("seq.nth", &[list, index]);
                let same = self.terms.app("=", &[element, only]);
                let fact = self.terms.app("=>", &[first, same]);
                self.wait(fact, level);
                continue;
            }
            let end = self.terms.app("seq.len", &[part]);
            let guard = [
                self.terms.app("<=", &[zero, there]),
                self.terms.app("<", &[there, end]),
            ];
            self.same_element(&guard, (list, index), (part, there), level);
            self.reach(part, Index { id: there, ..at }, level);
        }
    }

    /// Follows an index of `list` to the lists that are made from it.
    fn follow_to_wholes(&mut self, list: Id, at: Index, level: usize) {
        for whole in self.wholes.get(&list).cloned().unwrap_or_default() {
            if let Some([from, start, _]) = self.terms.args(whole, "seq.extract")
                && from == list
            {
                let there = self.terms.sum(&[(at.id, 1), (start, -1)], 0);
                self.reach(whole, Index { id: there, ..at }, level);
                continue;
            }
            let joined = self.terms.joined(whole);
            if joined.is_empty() {
                self.reach(whole, at, level);
            }
            for (part, before) in joined {
                if part != list {
                    continue;
                }
                let id = self.terms.sum(&[(at.id, 1), (before, 1)], 0);
                let climbs = at.climbs.saturating_add(usize::from(id != at.id));
                if climbs <= CLIMBS {
                    self.reach(whole, Index { id, climbs }, level);
                }
            }
        }
    }

    /// The element of one list is that of another, where `guard` holds.
    fn same_element(&mut self, guard: &[Id], one: (Id, Id), other: (Id, Id), level: usize) {
        let when = self.terms.app("and", guard);
        let one = self.terms.app("seq.nth", &[one.0, one.1]);
        let other = self.terms.app("seq.nth", &[other.0, other.1]);
        let same = self.terms.app("=", &[one, other]);
        let fact = self.terms.app("=>", &[when, same]);
        self.wait(fact, level);
    }

    /// The text of the question.
    fn write(&self) -> Option<String> {
        let mut out = String::new();
        for line in &self.head {
            out.push_str(line);
            out.push('\n');
        }
        for &fact in &self.facts {
            out.push_str("(assert ");
            self.terms.write(fact, &mut out, LENGTH)?;
            let _ = writeln!(out, ")");
        }
        out.push_str("(check-sat)\n");
        Some(out)
    }
}

/// The names in scope, from the innermost out.
struct Scope<'a> {
    names: Vec<(String, Id)>,
    outer: Option<&'a Scope<'a>>,
    /// The number of variables of the quantifiers around the place.
    binders: usize,
}

impl Scope<'_> {
    fn of(names: Vec<(String, Id)>, binders: usize) -> Scope<'static> {
        Scope {
            names,
            outer: None,
            binders,
        }
    }

    fn with(&self, names: Vec<(String, Id)>, binders: usize) -> Scope<'_> {
        Scope {
            names,
            outer: Some(self),
            binders: self.binders.saturating_add(binders),
        }
    }

    fn get(&self, name: &str) -> Option<Id> {
        let found = self.names.iter().find(|(known, _)| known == name);
        match (found, self.outer) {
            (Some(&(_, id)), _) => Some(id),
            (None, Some(outer)) => outer.get(name),
            (None, None) => None,
        }
    }
}

/// Whether `sort` is `(Seq …)`.
fn is_list(sort: &Sexp) -> bool {
    matches!(sort, Sexp::List(items) if items.first().and_then(Sexp::atom) == Some("Seq"))
}

fn definition(params: &Sexp, ret: &Sexp, body: &Sexp) -> Option<Definition> {
    let Sexp::List(params) = params else {
        return None;
    };
    let params = params
        .iter()
        .map(|param| match param {
            Sexp::List(param) => param.first().and_then(Sexp::atom).map(str::to_owned),
            Sexp::Atom(_) | Sexp::Str(_) => None,
        })
        .collect::<Option<Vec<String>>>()?;
    Some(Definition {
        params,
        body: body.clone(),
        is_list: is_list(ret),
    })
}
