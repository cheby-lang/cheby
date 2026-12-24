//! The terms of a question without quantifiers ([`super`]): each one is kept
//! once, so that equal terms have equal ids, however often a `let` or a
//! function's body is put in.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use rustc_hash::{FxHashMap, FxHashSet};

use super::super::smt::{self, Sexp};

/// A term, by its place in [`Terms`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(super) struct Id(usize);

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(super) enum Node {
    /// A symbol, a literal or an indexed name, as SMT-LIB writes it.
    Atom(String),
    /// A variable of a quantifier, by the number of those around it.
    Var(usize),
    List(Vec<Id>),
    /// The variables with their sorts, and the body.
    Forall(Vec<(Id, String)>, Id),
}

#[derive(Default)]
pub(super) struct Terms {
    nodes: Vec<Node>,
    /// The variables in each term that no quantifier in it binds, sorted.
    free: Vec<Vec<Id>>,
    known: FxHashMap<Node, Id>,
}

/// `name` as a quoted symbol, or as it is when it needs no quotes.
pub(super) fn symbol(name: &str) -> String {
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "~!@$%^&*_-+=<>.?/:#".contains(c));
    if plain && !name.contains("::") {
        name.to_owned()
    } else {
        smt::sym(name)
    }
}

/// An S-expression as text.
pub(super) fn text(term: &Sexp) -> String {
    match term {
        Sexp::Atom(name) => symbol(name),
        Sexp::Str(value) => smt::string(value),
        Sexp::List(items) => {
            let items: Vec<String> = items.iter().map(text).collect();
            format!("({})", items.join(" "))
        }
    }
}

impl Terms {
    pub(super) fn node(&self, id: Id) -> &Node {
        static NONE: Node = Node::Var(usize::MAX);
        self.nodes.get(id.0).unwrap_or(&NONE)
    }

    fn intern(&mut self, node: Node) -> Id {
        if let Some(&id) = self.known.get(&node) {
            return id;
        }
        let id = Id(self.nodes.len());
        let mut free: Vec<Id> = match &node {
            Node::Atom(_) => Vec::new(),
            Node::Var(_) => vec![id],
            Node::List(items) => items.iter().flat_map(|&item| self.free_in(item)).collect(),
            Node::Forall(vars, body) => self
                .free_in(*body)
                .filter(|id| !vars.iter().any(|(var, _)| var == id))
                .collect(),
        };
        free.sort_unstable();
        free.dedup();
        self.nodes.push(node.clone());
        self.free.push(free);
        self.known.insert(node, id);
        id
    }

    fn free_in(&self, id: Id) -> impl Iterator<Item = Id> + '_ {
        self.free.get(id.0).into_iter().flatten().copied()
    }

    /// Whether `id` names no variable of a quantifier around it.
    pub(super) fn is_ground(&self, id: Id) -> bool {
        self.free_in(id).next().is_none()
    }

    pub(super) fn atom(&mut self, text: &str) -> Id {
        self.intern(Node::Atom(text.to_owned()))
    }

    /// The variable of a quantifier with `outer` others around it.
    pub(super) fn variable(&mut self, outer: usize) -> Id {
        self.intern(Node::Var(outer))
    }

    pub(super) fn forall(&mut self, vars: Vec<(Id, String)>, body: Id) -> Id {
        self.intern(Node::Forall(vars, body))
    }

    pub(super) fn app(&mut self, name: &str, args: &[Id]) -> Id {
        let mut items = vec![self.atom(name)];
        items.extend(args);
        self.list(items)
    }

    /// The text of `id` when it is an atom.
    pub(super) fn name(&self, id: Id) -> Option<&str> {
        match self.node(id) {
            Node::Atom(text) => Some(text),
            Node::Var(_) | Node::List(_) | Node::Forall(..) => None,
        }
    }

    /// The arguments of `id` when it is `name` of that many.
    pub(super) fn args<const N: usize>(&self, id: Id, name: &str) -> Option<[Id; N]> {
        let Node::List(items) = self.node(id) else {
            return None;
        };
        let (&head, args) = items.split_first()?;
        (self.name(head) == Some(name))
            .then(|| <[Id; N]>::try_from(args).ok())
            .flatten()
    }

    /// The list of `items`, or a simpler term that equals it for all values.
    pub(super) fn list(&mut self, items: Vec<Id>) -> Id {
        let id = self.intern(Node::List(items));
        if let Some(simpler) = self.simpler_truth(id).or_else(|| self.simpler_list(id)) {
            return simpler;
        }
        id
    }

    /// What `id` is when its arguments show whether it holds.
    fn simpler_truth(&mut self, id: Id) -> Option<Id> {
        let Node::List(items) = self.node(id) else {
            return None;
        };
        let (&head, args) = items.split_first()?;
        let head = self.name(head)?;
        let is = |id: Id, truth: &str| self.name(id) == Some(truth);
        let truth = match (head, args) {
            ("=", &[a, b]) if a == b => true,
            ("=", &[a, b]) => {
                if let (Some(a), Some(b)) = (self.literal(a), self.literal(b)) {
                    a == b
                } else if self.is_empty(b) {
                    // An empty list is the one of length 0.
                    let (length, zero) = (self.app("seq.len", &[a]), self.atom("0"));
                    return Some(self.app("=", &[length, zero]));
                } else {
                    return None;
                }
            }
            ("<=", &[a, b]) => self.literal(a)? <= self.literal(b)?,
            ("<", &[a, b]) if a == b => false,
            ("<", &[a, b]) => self.literal(a)? < self.literal(b)?,
            ("not", &[a]) if is(a, "true") => false,
            ("not", &[a]) if is(a, "false") => true,
            ("and", args) if args.iter().any(|&arg| is(arg, "false")) => false,
            ("or", args) if args.iter().any(|&arg| is(arg, "true")) => true,
            ("and" | "or", args) => {
                let neutral = if head == "and" { "true" } else { "false" };
                let mut rest = args.to_vec();
                rest.retain(|&arg| !is(arg, neutral));
                match rest.as_slice() {
                    [] => head == "and",
                    [one] => return Some(*one),
                    _ if rest.len() == args.len() => return None,
                    _ => {
                        let head = head.to_owned();
                        return Some(self.app(&head, &rest));
                    }
                }
            }
            ("=>", &[a, b]) if is(a, "true") => return Some(b),
            ("=>", &[a, b]) if is(a, "false") || is(b, "true") => true,
            ("ite", &[when, yes, _]) if is(when, "true") => return Some(yes),
            ("ite", &[when, _, no]) if is(when, "false") => return Some(no),
            ("ite", &[_, yes, no]) if yes == no => return Some(yes),
            _ => return None,
        };
        Some(self.atom(if truth { "true" } else { "false" }))
    }

    /// The element, the length or the part of a list whose start is written,
    /// and the rest of a rest.
    fn simpler_list(&mut self, id: Id) -> Option<Id> {
        if let Some([list]) = self.args(id, "seq.len")
            && self.args::<3>(list, "ite").is_some()
        {
            return Some(self.read(list, "seq.len", None));
        }
        if let Some([list, index]) = self.args(id, "seq.nth") {
            if self.args::<3>(list, "ite").is_some() {
                return Some(self.read(list, "seq.nth", Some(index)));
            }
            let &first = self.pieces(list).first()?;
            let [element] = self.args(first, "seq.unit")?;
            return (self.literal(index) == Some(0)).then_some(element);
        }
        if let Some([list]) = self.args(id, "seq.len") {
            let known = self.is_made(list);
            return known.then(|| self.length(list));
        }
        let [list, start, count] = self.args(id, "seq.extract")?;
        let from = usize::try_from(self.literal(start)?).ok()?;
        let count = self.sum(&[(count, 1)], 0);
        // Elements that are written before the start are not in the part.
        let pieces = self.pieces(list);
        let gone = pieces
            .iter()
            .take(from)
            .take_while(|&&piece| self.args::<1>(piece, "seq.unit").is_some())
            .count();
        let left = pieces.get(gone..).filter(|left| !left.is_empty())?;
        let list = match left {
            [one] => *one,
            left => {
                let left = left.to_vec();
                self.app("seq.++", &left)
            }
        };
        let from = i64::try_from(from.saturating_sub(gone)).ok()?;
        let length = self.app("seq.len", &[list]);
        // The rest of a list is a part that goes to its end.
        let is_rest = count == self.sum(&[(length, 1)], from.checked_neg()?);
        if from == 0 && is_rest {
            return Some(list);
        }
        if is_rest
            && let Some([whole, before, size]) = self.args(list, "seq.extract")
            // A part that starts before the first element is empty (D-3099).
            && let Some(before) = self.literal(before).filter(|&at| at >= 0)
        {
            let length = self.app("seq.len", &[whole]);
            if size == self.sum(&[(length, 1)], before.checked_neg()?) {
                let before = before.checked_add(from)?;
                let count = self.sum(&[(length, 1)], before.checked_neg()?);
                return Some(self.part(whole, before, count));
            }
        }
        Some(self.part(list, from, count))
    }

    /// `seq.extract` as it is written.
    fn part(&mut self, list: Id, start: i64, count: Id) -> Id {
        let head = self.atom("seq.extract");
        let start = self.number(start);
        self.intern(Node::List(vec![head, list, start, count]))
    }

    /// The integer that `id` writes.
    pub(super) fn literal(&self, id: Id) -> Option<i64> {
        if let Some(text) = self.name(id) {
            return text.parse().ok();
        }
        let [value] = self.args(id, "-")?;
        self.name(value)?.parse::<i64>().ok()?.checked_neg()
    }

    pub(super) fn is_empty(&self, list: Id) -> bool {
        self.name(list)
            .is_some_and(|text| text.starts_with("(as seq.empty "))
    }

    /// The parts of `seq.++`, or the list itself.
    fn pieces(&self, list: Id) -> Vec<Id> {
        if let Node::List(items) = self.node(list)
            && let Some((&head, parts)) = items.split_first()
            && self.name(head) == Some("seq.++")
        {
            return parts.to_vec();
        }
        vec![list]
    }

    fn length(&mut self, list: Id) -> Id {
        let mut terms = Vec::new();
        let mut known = 0_i64;
        for part in self.pieces(list) {
            if self.args::<1>(part, "seq.unit").is_some() {
                known = known.saturating_add(1);
            } else if !self.is_empty(part) {
                let head = self.atom("seq.len");
                terms.push((self.intern(Node::List(vec![head, part])), 1));
            }
        }
        self.sum(&terms, known)
    }

    /// `name` of `list`, and of `index` when it takes one: of each branch
    /// where the list is one of two.
    pub(super) fn read(&mut self, list: Id, name: &str, index: Option<Id>) -> Id {
        if let Some([when, yes, no]) = self.args(list, "ite") {
            let yes = self.read(yes, name, index);
            let no = self.read(no, name, index);
            return self.app("ite", &[when, yes, no]);
        }
        let mut args = vec![list];
        args.extend(index);
        self.app(name, &args)
    }

    /// What is so of the length of `list`, whatever its elements are.
    pub(super) fn lengths(&mut self, list: Id) -> Vec<Id> {
        let head = self.atom("seq.len");
        let length = self.intern(Node::List(vec![head, list]));
        let zero = self.atom("0");
        let equals = self.atom("=");
        if self.is_made(list) {
            let sum = self.length(list);
            // As it is written, since the sum is what stands for it elsewhere.
            return vec![self.intern(Node::List(vec![equals, length, sum]))];
        }
        let mut out = vec![self.app("<=", &[zero, length])];
        if let Some([from, start, count]) = self.args(list, "seq.extract") {
            let whole = self.app("seq.len", &[from]);
            let left = self.sum(&[(whole, 1), (start, -1)], 0);
            let none = [
                self.app("<", &[start, zero]),
                self.app("<=", &[count, zero]),
                self.app("<=", &[left, zero]),
            ];
            let none = self.app("or", &none);
            let is_shorter = self.app("<", &[left, count]);
            let some = self.app("ite", &[is_shorter, left, count]);
            let value = self.app("ite", &[none, zero, some]);
            out.push(self.app("=", &[length, value]));
        }
        out
    }

    /// Whether `id` is written as a list with parts, or as an empty one.
    pub(super) fn is_made(&self, id: Id) -> bool {
        self.args::<1>(id, "seq.unit").is_some() || self.pieces(id).len() > 1 || self.is_empty(id)
    }

    /// Whether `id` is a list that is written, or a part of one, or a name.
    pub(super) fn is_part(&self, id: Id) -> bool {
        self.is_made(id) || self.args::<3>(id, "seq.extract").is_some() || self.name(id).is_some()
    }

    /// The lists that `list` is made from.
    pub(super) fn list_parts(&self, list: Id) -> Vec<Id> {
        if let Some([from, _, _]) = self.args(list, "seq.extract") {
            return vec![from];
        }
        if let Some([_, yes, no]) = self.args(list, "ite") {
            return vec![yes, no];
        }
        let mut pieces = self.pieces(list);
        pieces.retain(|&piece| piece != list);
        pieces
    }

    /// The parts of a list that `seq.++` or `seq.unit` writes, each with the
    /// length of those before it.
    pub(super) fn joined(&mut self, list: Id) -> Vec<(Id, Id)> {
        if self.args::<1>(list, "seq.unit").is_none() && self.pieces(list).len() < 2 {
            return Vec::new();
        }
        let mut before = self.atom("0");
        let mut out = Vec::new();
        for part in self.pieces(list) {
            if self.is_empty(part) {
                continue;
            }
            out.push((part, before));
            let length = self.length(part);
            before = self.sum(&[(before, 1), (length, 1)], 0);
        }
        out
    }

    /// That an element of a list and what comes after it are the rest of the
    /// list from that element on, when `list` puts such two together: so
    /// `[b, ..rest]` is the rest of `[a, b, ..rest]`. The element is written as
    /// one of the list before the elements at its start were left out, which is
    /// the same element where there is one, as the condition of the fact says.
    pub(super) fn put_together(&mut self, list: Id) -> Option<Id> {
        let pieces = self.pieces(list);
        let &[first, rest] = pieces.as_slice() else {
            return None;
        };
        let [element] = self.args(first, "seq.unit")?;
        let [from, index] = self.args(element, "seq.nth")?;
        let index = self.literal(index).filter(|&index| index >= 0)?;
        let length = self.app("seq.len", &[from]);
        let count = self.sum(&[(length, 1)], index.checked_neg()?);
        let index = self.number(index);
        let whole = self.app("seq.extract", &[from, index, count]);
        // The two are of one list when the rest of the whole is the rest.
        let length = self.app("seq.len", &[whole]);
        let count = self.sum(&[(length, 1)], -1);
        let one = self.atom("1");
        if self.app("seq.extract", &[whole, one, count]) != rest {
            return None;
        }
        let zero = self.atom("0");
        let is_there = self.app("<", &[zero, length]);
        let same = self.app("=", &[list, whole]);
        Some(self.app("=>", &[is_there, same]))
    }

    /// The sum of `terms`, each with its factor, and `constant`, in the one
    /// form that equal sums of the same values have. A sum that is too long to
    /// take apart, or whose numbers are too great, stays as it is written.
    pub(super) fn sum(&mut self, terms: &[(Id, i64)], constant: i64) -> Id {
        let (factors, total) = self
            .summands(terms, constant)
            .unwrap_or_else(|| (terms.to_vec(), constant));
        let mut parts = Vec::new();
        for (id, factor) in factors {
            match factor {
                0 => {}
                1 => parts.push(id),
                _ => {
                    let factor = self.number(factor);
                    let head = self.atom("*");
                    parts.push(self.intern(Node::List(vec![head, factor, id])));
                }
            }
        }
        if total != 0 || parts.is_empty() {
            parts.push(self.number(total));
        }
        if let [one] = parts.as_slice() {
            return *one;
        }
        let mut items = vec![self.atom("+")];
        items.extend(parts);
        self.intern(Node::List(items))
    }

    /// The values that `terms` and `constant` add up, each once, and the rest.
    fn summands(&self, terms: &[(Id, i64)], constant: i64) -> Option<(Vec<(Id, i64)>, i64)> {
        let mut total = constant;
        let mut factors: BTreeMap<Id, i64> = BTreeMap::new();
        let mut work: Vec<(Id, i64)> = terms.to_vec();
        let mut taken = 0_usize;
        while let Some((id, factor)) = work.pop() {
            taken = taken.saturating_add(1);
            if taken > 1000 {
                return None;
            }
            if let Some(n) = self.name(id).and_then(|text| text.parse::<i64>().ok()) {
                total = total.checked_add(n.checked_mul(factor)?)?;
                continue;
            }
            if let Node::List(items) = self.node(id)
                && let Some((&head, args)) = items.split_first()
                && let Some(op @ ("+" | "-")) = self.name(head)
            {
                let one = args.len() == 1;
                let less = factor.checked_neg()?;
                for (at, &arg) in args.iter().enumerate() {
                    let minus = op == "-" && (one || at > 0);
                    work.push((arg, if minus { less } else { factor }));
                }
                continue;
            }
            let slot = factors.entry(id).or_default();
            *slot = slot.checked_add(factor)?;
        }
        Some((factors.into_iter().collect(), total))
    }

    fn number(&mut self, n: i64) -> Id {
        if n < 0 {
            let value = self.atom(&n.unsigned_abs().to_string());
            let head = self.atom("-");
            self.intern(Node::List(vec![head, value]))
        } else {
            self.atom(&n.to_string())
        }
    }

    /// Each term in `id` once, the parts of one before it, and `id` last. A
    /// quantifier is one term, and what is in it is not among them.
    pub(super) fn parts(&self, id: Id) -> Vec<Id> {
        let mut out = Vec::new();
        let mut seen: FxHashSet<Id> = FxHashSet::default();
        let mut work = vec![(id, false)];
        while let Some((id, done)) = work.pop() {
            if done {
                out.push(id);
            } else if seen.insert(id) {
                work.push((id, true));
                if let Node::List(items) = self.node(id) {
                    work.extend(items.iter().rev().map(|&item| (item, false)));
                }
            }
        }
        out
    }

    /// `id` with `value`, which names no variable, for `var`.
    pub(super) fn replace(&mut self, id: Id, var: Id, value: Id) -> Id {
        let mut done: FxHashMap<Id, Id> = FxHashMap::default();
        done.insert(var, value);
        let mut work = vec![(id, false)];
        while let Some((id, ready)) = work.pop() {
            if done.contains_key(&id) {
                continue;
            }
            if !self.free_in(id).any(|free| free == var) {
                done.insert(id, id);
                continue;
            }
            let node = self.node(id).clone();
            if !ready {
                work.push((id, true));
                match &node {
                    Node::List(items) => work.extend(items.iter().map(|&item| (item, false))),
                    Node::Forall(_, body) => work.push((*body, false)),
                    Node::Atom(_) | Node::Var(_) => {}
                }
                continue;
            }
            let of = |id: &Id| done.get(id).copied().unwrap_or(*id);
            let new = match node {
                Node::List(items) => {
                    let items = items.iter().map(of).collect();
                    self.list(items)
                }
                Node::Forall(vars, body) => {
                    let body = of(&body);
                    self.forall(vars, body)
                }
                Node::Atom(_) | Node::Var(_) => id,
            };
            done.insert(id, new);
        }
        done.get(&id).copied().unwrap_or(id)
    }

    /// The body of a quantifier without the patterns around it.
    pub(super) fn without_patterns(&self, body: Id) -> Id {
        match self.node(body) {
            Node::List(items) if items.first().and_then(|&head| self.name(head)) == Some("!") => {
                items.get(1).copied().unwrap_or(body)
            }
            Node::List(_) | Node::Atom(_) | Node::Var(_) | Node::Forall(..) => body,
        }
    }

    /// The lists whose element at `var` stands in `body`, and that name no
    /// variable themselves.
    pub(super) fn lists_at(&self, body: Id, var: Id) -> Vec<Id> {
        let mut out = Vec::new();
        for part in self.parts(body) {
            if let Some([list, index]) = self.args(part, "seq.nth")
                && index == var
                && self.is_ground(list)
                && !out.contains(&list)
            {
                out.push(list);
            }
        }
        out
    }

    /// Writes `id` to `out`: `None` when that makes it longer than `most`.
    pub(super) fn write(&self, id: Id, out: &mut String, most: usize) -> Option<()> {
        enum Step {
            Term(Id),
            Text(&'static str),
        }
        let mut work = vec![Step::Term(id)];
        while let Some(step) = work.pop() {
            if out.len() > most {
                return None;
            }
            let id = match step {
                Step::Text(text) => {
                    out.push_str(text);
                    continue;
                }
                Step::Term(id) => id,
            };
            match self.node(id) {
                Node::Atom(text) => out.push_str(text),
                Node::Var(outer) => out.push_str(&variable_name(*outer)),
                Node::List(items) => {
                    out.push('(');
                    work.push(Step::Text(")"));
                    for (at, &item) in items.iter().enumerate().rev() {
                        work.push(Step::Term(item));
                        if at > 0 {
                            work.push(Step::Text(" "));
                        }
                    }
                }
                Node::Forall(vars, body) => {
                    out.push_str("(forall (");
                    for (var, sort) in vars {
                        if let Node::Var(outer) = self.node(*var) {
                            let _ = write!(out, "({} {sort})", variable_name(*outer));
                        }
                    }
                    out.push_str(") ");
                    work.push(Step::Text(")"));
                    work.push(Step::Term(*body));
                }
            }
        }
        Some(())
    }
}

fn variable_name(outer: usize) -> String {
    format!("|v~{outer}|")
}
