//! Programs about waits, handles and calls, for the comparison of the
//! targets (D-718, testing.md §8).
//!
//! [`super::generator`] builds programs of pure values. What the JS target does
//! differently from native lies elsewhere: a function that may wait is a
//! generator there and any other is a plain function, a tail call may go
//! through a trampoline, and the values that hold a handle are counted by
//! hand. So these programs are made of
//!
//! - functions that wait, themselves or through a function value, a `dyn`
//!   value, a dictionary or a type parameter, next to ones that never do,
//! - channel senders in records, lists, options, tuples and closures. Every
//!   function gets the receivers, and `kit::watch` prints which senders are
//!   gone, so the output shows when each was released,
//! - loops of tail calls, to the function itself, to another one, through a
//!   function value and modulo cons, whose steps make closures,
//! - panics, scopes that catch them, and fibers that a scope ends.
//!
//! Every expression is built for a type that is known, every `let` has its
//! type, and every name is new, so a program checks by construction. The
//! recursion goes down a counter, and a budget bounds the work of a call. The
//! output does not depend on the schedule: a fiber is joined where it is made,
//! or prints nothing.
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a choice among many types names those it is for"
)]

use std::fmt::Write as _;

use super::Program;
use super::source::Source;

/// The most steps of a counted recursion.
const STEPS: usize = 4;
/// The most work of one call, in calls.
const CALL_BUDGET: u64 = 400;
/// The most work of one call of a function value.
const VALUE_BUDGET: u64 = 12;
/// How many senders `main` makes for a call.
const SENDERS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ty {
    Int,
    Bool,
    Str,
    Float,
    /// A channel's sender, a handle.
    Sender,
    /// `dyn act::Act`.
    Dyn,
    /// The type parameter `A`.
    Param,
    /// The type parameter `B: act::Act`.
    Bound,
    /// A type that satisfies `act::Act`: `one::One`, `two::Two` or
    /// `three::Three`.
    Act(usize),
    Rec(usize),
    Sum(usize),
    Opt(Box<Self>),
    List(Box<Self>),
    Pair(Box<Self>, Box<Self>),
    Fun(Vec<Self>, Box<Self>),
}

impl Ty {
    fn opt(item: Self) -> Self {
        Self::Opt(Box::new(item))
    }

    fn list(item: Self) -> Self {
        Self::List(Box::new(item))
    }

    fn fun(params: Vec<Self>, ret: Self) -> Self {
        Self::Fun(params, Box::new(ret))
    }

    fn text(&self) -> String {
        match self {
            Self::Int => "Int".to_owned(),
            Self::Bool => "Bool".to_owned(),
            Self::Str => "String".to_owned(),
            Self::Float => "Float".to_owned(),
            Self::Sender => "channel::Sender<Int>".to_owned(),
            Self::Dyn => "dyn act::Act".to_owned(),
            Self::Param => "A".to_owned(),
            Self::Bound => "B".to_owned(),
            Self::Act(0) => "one::One".to_owned(),
            Self::Act(1) => "two::Two".to_owned(),
            Self::Act(_) => "three::Three".to_owned(),
            Self::Rec(n) => format!("R{n}"),
            Self::Sum(n) => format!("S{n}"),
            Self::Opt(t) => format!("Option<{}>", t.text()),
            Self::List(t) => format!("List<{}>", t.text()),
            Self::Pair(a, b) => format!("({}, {})", a.text(), b.text()),
            Self::Fun(ps, r) => {
                format!("fn({}) -> {}", joined(ps.iter().map(Self::text)), r.text())
            }
        }
    }

    /// The type with `a` for `A` and `b` for `B`.
    fn with(&self, a: &Self, b: &Self) -> Self {
        match self {
            Self::Param => a.clone(),
            Self::Bound => b.clone(),
            Self::Opt(t) => Self::opt(t.with(a, b)),
            Self::List(t) => Self::list(t.with(a, b)),
            Self::Pair(x, y) => Self::Pair(Box::new(x.with(a, b)), Box::new(y.with(a, b))),
            Self::Fun(ps, r) => Self::fun(ps.iter().map(|p| p.with(a, b)).collect(), r.with(a, b)),
            other => other.clone(),
        }
    }
}

fn joined(parts: impl Iterator<Item = String>) -> String {
    parts.collect::<Vec<_>>().join(", ")
}

#[derive(Debug, Clone)]
struct FnDef {
    name: String,
    /// The types of the parameters after the receivers and the first sender.
    params: Vec<Ty>,
    ret: Ty,
    /// Whether the first of `params` counts the steps.
    counted: bool,
    cost: u64,
}

/// What a function's steps do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Plain,
    /// It calls itself, or the other one of a pair, in tail position.
    Loop,
    /// The same, with a function value that each step wraps in a new one.
    Continuation,
    /// Its result is a list whose rest is the next step.
    Cons,
    /// Its result is a sum type's value around the next step.
    Wrap(usize),
}

struct Gen {
    src: Source,
    recs: Vec<Vec<Ty>>,
    /// The item type of each sum type.
    sums: Vec<Ty>,
    fns: Vec<FnDef>,
    env: Vec<(String, Ty)>,
    /// The lines of the blocks that are being written, the innermost last.
    blocks: Vec<Vec<String>>,
    /// The scopes whose body is being written.
    scopes: Vec<String>,
    /// Whether `A` and `B` may be named.
    is_generic: bool,
    fresh: usize,
    cost: u64,
    budget: u64,
    mult: u64,
}

/// The program of `seed`. The same seed always gives the same one.
#[must_use]
pub fn generate_effects(seed: u64) -> Program {
    let mut g = Gen {
        // Another stream than the other generator's, so that a seed of both
        // makes different choices.
        src: Source::Seeded(seed ^ 0x5DEE_CE66_D1CE_4E5B),
        recs: Vec::new(),
        sums: Vec::new(),
        fns: Vec::new(),
        env: Vec::new(),
        blocks: Vec::new(),
        scopes: Vec::new(),
        is_generic: false,
        fresh: 0,
        cost: 0,
        budget: CALL_BUDGET,
        mult: 1,
    };
    let main = g.main_module(seed);
    let file = |path: &str, text: &str| (path.to_owned(), text.to_owned());
    Program {
        seed,
        files: vec![
            file("cheby.toml", super::MANIFEST),
            ("src/main.cheby".to_owned(), main),
            file("src/kit.cheby", KIT),
            file("src/act.cheby", ACT),
            file("src/one.cheby", ONE),
            file("src/two.cheby", TWO),
            file("src/three.cheby", THREE),
        ],
    }
}

const KIT: &str = r#"//! What every generated function may call.

import std::channel
import std::fiber
import std::io
import std::list
import std::string

/// Prints which of the channels of `watched` have lost their sender.
fn watch(watched: List<channel::Receiver<Int>>, label: String) {
  let states = list::map(watched, fn(rx) {
    case channel::receive_now(rx) {
      None => "open"
      Some(Ok(n)) => "{n}"
      Some(Err(_)) => "gone"
    }
  })
  let line = string::join(states, " ")
  io::println("{label}: {line}")
}

/// Waits for the other fibers once.
fn pause() {
  fiber::yield_now()
}

fn slow(n: Int) -> Int {
  pause()
  n + 1
}

fn quick(n: Int) -> Int {
  n + 2
}

fn say(label: String, n: Int) -> Int {
  io::println("{label} {n}")
  n
}

fn fails(label: String, n: Int) -> Bool {
  io::println("{label}?")
  n % 5 == 0
}

/// Sends `n` if there is room, which keeps the sender until then.
fn put(tx: channel::Sender<Int>, n: Int) -> Int {
  case channel::send_now(tx, n) {
    Ok(_) => n
    Err(_) => 0
  }
}

/// Runs `f` and gives the value for a panic otherwise.
fn caught<T>(f: fn() -> T, otherwise: fn() -> T) -> T {
  case fiber::scope(fn(_) { f() }) {
    Ok(v) => v
    Err(p) => {
      io::println("caught " + fiber::message(p))
      otherwise()
    }
  }
}
"#;

const ACT: &str = "//! An interface that some types satisfy with a function that waits.

interface Act {
  fn act(value: Self, n: Int) -> Int
}

fn twice<T: Act>(x: T, n: Int) -> Int {
  Act::act(x, Act::act(x, n))
}

fn times<T: Act>(x: T, n: Int, acc: Int) -> Int {
  case n {
    0 => acc
    _ => times(x, n - 1, Act::act(x, acc))
  }
}

fn actor<T: Act>(x: T) -> fn(Int) -> Int {
  fn(n) { Act::act(x, n) }
}

fn hidden<T: Act>(x: T) -> dyn Act {
  x
}
";

const ONE: &str = "//! A type whose function waits and which holds a handle.

import std::channel

import progen::kit

type One {
  tx: channel::Sender<Int>,
  n: Int,
}

fn act(x: One, n: Int) -> Int {
  kit::pause()
  (x.n + n) % 1009
}
";

const TWO: &str = "//! A type whose function calls a function value.

type Two {
  f: fn(Int) -> Int,
}

fn act(x: Two, n: Int) -> Int {
  let Two { f } = x
  f(n)
}
";

const THREE: &str = "//! A type whose function never waits.

type Three {
  n: Int,
}

fn act(x: Three, n: Int) -> Int {
  (x.n * n) % 1009
}
";

impl Gen {
    fn name(&mut self, base: &str) -> String {
        self.fresh = self.fresh.saturating_add(1);
        format!("{base}{}", self.fresh)
    }

    fn push(&mut self, line: String) {
        if let Some(block) = self.blocks.last_mut() {
            block.push(line);
        }
    }

    fn charge(&mut self, cost: u64) -> bool {
        let total = self.cost.saturating_add(cost.saturating_mul(self.mult));
        if total > self.budget {
            return false;
        }
        self.cost = total;
        true
    }

    // Types

    fn small_type(&mut self) -> Ty {
        match self.src.below(9) {
            0 | 1 => Ty::Int,
            2 => Ty::Str,
            3 => Ty::Float,
            4 | 5 => Ty::Sender,
            6 => Ty::Dyn,
            7 => Ty::fun(vec![Ty::Int], Ty::Int),
            _ if self.is_generic => Ty::Param,
            _ => Ty::Bool,
        }
    }

    fn any_type(&mut self, depth: u32) -> Ty {
        if depth == 0 {
            return self.small_type();
        }
        let less = depth.saturating_sub(1);
        match self.src.below(12) {
            0 if !self.recs.is_empty() => Ty::Rec(self.src.below(self.recs.len())),
            1 if !self.sums.is_empty() => Ty::Sum(self.src.below(self.sums.len())),
            2 => Ty::opt(self.any_type(less)),
            3 => Ty::list(self.any_type(less)),
            4 => {
                let a = self.any_type(less);
                let b = self.any_type(less);
                Ty::Pair(Box::new(a), Box::new(b))
            }
            5 => {
                let n = self.src.below(3);
                let params = (0..n).map(|_| self.any_type(less)).collect();
                let ret = self.any_type(less);
                Ty::fun(params, ret)
            }
            6 if self.is_generic => Ty::Bound,
            7 => Ty::Act(self.src.below(3)),
            _ => self.small_type(),
        }
    }

    // Expressions

    /// A variable of type `ty`, or a field of a record that one holds.
    fn known(&mut self, ty: &Ty) -> Option<String> {
        let mut found = Vec::new();
        for (name, t) in &self.env {
            if t == ty {
                found.push(name.clone());
            } else if let Ty::Rec(n) = t
                && let Some(fields) = self.recs.get(*n)
            {
                for (i, f) in fields.iter().enumerate() {
                    if f == ty {
                        found.push(format!("{name}.k{i}"));
                    }
                }
            }
        }
        // Often the newest one, so that values flow from line to line.
        if self.src.chance(40) {
            return found.last().cloned();
        }
        self.src.pick(&found).cloned()
    }

    fn sender(&mut self) -> String {
        self.known(&Ty::Sender).unwrap_or_else(|| "t0".to_owned())
    }

    /// A call of a variable that gives `ty`.
    fn value_call(&mut self, ty: &Ty, depth: u32) -> Option<String> {
        let found: Vec<(String, Vec<Ty>)> = self
            .env
            .iter()
            .filter_map(|(name, t)| match t {
                Ty::Fun(ps, r) if **r == *ty => Some((name.clone(), ps.clone())),
                _ => None,
            })
            .collect();
        let (name, params) = self.src.pick(&found)?.clone();
        if !self.charge(VALUE_BUDGET) {
            return None;
        }
        let args = joined(
            params
                .iter()
                .map(|p| self.expr(p, depth))
                .collect::<Vec<_>>()
                .into_iter(),
        );
        Some(format!("{name}({args})"))
    }

    /// The types for `A` and `B` with which a function gives `ty`.
    fn instance(&mut self, ret: &Ty, ty: &Ty) -> Option<(Ty, Ty)> {
        let a = match (ret, ty) {
            (Ty::Param, t) => t.clone(),
            (Ty::Opt(r), Ty::Opt(t)) | (Ty::List(r), Ty::List(t)) if **r == Ty::Param => {
                (**t).clone()
            }
            _ => self.small_type(),
        };
        let b = match self.src.below(5) {
            0 => Ty::Dyn,
            n => Ty::Act(n.saturating_sub(1).min(2)),
        };
        let b = if *ret == Ty::Bound { ty.clone() } else { b };
        let fits = matches!(b, Ty::Dyn | Ty::Act(_) | Ty::Bound) && ret.with(&a, &b) == *ty;
        fits.then_some((a, b))
    }

    fn call(&mut self, ty: &Ty, depth: u32) -> Option<String> {
        let n = self.src.below(self.fns.len());
        let def = self.fns.get(n)?.clone();
        let (a, b) = self.instance(&def.ret, ty)?;
        if !self.charge(def.cost) {
            return None;
        }
        let first = self.sender();
        let mut args = vec!["w".to_owned(), first];
        for (i, p) in def.params.iter().enumerate() {
            args.push(if i == 0 && def.counted {
                self.src.below(STEPS.saturating_add(1)).to_string()
            } else {
                self.expr(&p.with(&a, &b), depth)
            });
        }
        Some(format!("{}({})", def.name, args.join(", ")))
    }

    fn expr(&mut self, ty: &Ty, depth: u32) -> String {
        let less = depth.saturating_sub(1);
        if (depth == 0 || self.src.chance(35))
            && let Some(e) = self.known(ty)
        {
            return e;
        }
        if depth > 0 {
            let found = match self.src.below(10) {
                0..=2 => self.call(ty, less),
                3..=5 => self.value_call(ty, less),
                6 => {
                    let of = Ty::opt(ty.clone());
                    let a = self.expr(&of, less);
                    let b = self.expr(ty, less);
                    Some(format!("option::unwrap_or({a}, {b})"))
                }
                7 => Some(self.chosen(ty, less)),
                _ => None,
            };
            if let Some(e) = found {
                return e;
            }
        }
        self.made(ty, less, depth == 0)
    }

    /// A new value of `ty`, as small as can be if `is_leaf`.
    fn made(&mut self, ty: &Ty, less: u32, is_leaf: bool) -> String {
        match ty {
            Ty::Int => self.int(less, is_leaf),
            Ty::Bool => self.bool(less, is_leaf),
            Ty::Str => match self.known(&Ty::Int) {
                Some(v) if !v.contains('.') && self.src.chance(60) => format!("\"s{{{v}}}\""),
                _ => format!("\"{}\"", self.src.below(90)),
            },
            Ty::Float if is_leaf => format!("{}.5", self.src.below(9)),
            Ty::Float => match self.src.below(3) {
                0 => {
                    let n = self.expr(&Ty::Int, less);
                    format!("float::from_int({n})")
                }
                1 => format!("-{}.0", self.src.below(3)),
                _ => {
                    let a = self.expr(ty, less);
                    let b = self.expr(ty, less);
                    format!("({a} - {b})")
                }
            },
            Ty::Sender => self.sender(),
            Ty::Dyn => self.hidden(less),
            // A generic function always has a value of each parameter.
            Ty::Param => self.known(ty).unwrap_or_else(|| "a0".to_owned()),
            Ty::Bound => self.known(ty).unwrap_or_else(|| "b0".to_owned()),
            Ty::Act(0) => {
                let tx = self.sender();
                let n = self.expr(&Ty::Int, less);
                format!("one::One {{ tx: {tx}, n: {n} }}")
            }
            Ty::Act(1) => {
                let f = self.expr(&Ty::fun(vec![Ty::Int], Ty::Int), less);
                format!("two::Two {{ f: {f} }}")
            }
            Ty::Act(_) => {
                let n = self.expr(&Ty::Int, less);
                format!("three::Three {{ n: {n} }}")
            }
            Ty::Rec(n) => self.record(*n, less, is_leaf),
            Ty::Sum(n) => self.sum(*n, less, is_leaf),
            Ty::Opt(t) => {
                if self.src.chance(if is_leaf { 80 } else { 25 }) {
                    return self.bound(ty, "None");
                }
                if self.src.chance(30) {
                    let from = self.small_type();
                    let o = self.expr(&Ty::opt(from.clone()), less);
                    let f = self.expr(&Ty::fun(vec![from], (**t).clone()), less);
                    return format!("option::map({o}, {f})");
                }
                format!("Some({})", self.expr(t, less))
            }
            Ty::List(t) => self.list(t, less, is_leaf),
            Ty::Pair(a, b) => {
                let a = self.expr(a, less);
                let b = self.expr(b, less);
                format!("({a}, {b})")
            }
            Ty::Fun(params, ret) => self.function_value(params, ret, less),
        }
    }

    /// `text`, whose type its own text does not give, in a `let`.
    fn bound(&mut self, ty: &Ty, text: &str) -> String {
        let v = self.name("v");
        self.push(format!("let {v}: {} = {text}", ty.text()));
        v
    }

    fn int(&mut self, less: u32, is_leaf: bool) -> String {
        if is_leaf {
            return self.src.below(50).to_string();
        }
        match self.src.below(14) {
            0 => self.src.below(1000).to_string(),
            1 | 2 => {
                let label = self.name("i");
                let n = self.expr(&Ty::Int, less);
                format!("kit::say(\"{label}\", {n})")
            }
            3 => {
                let a = self.expr(&Ty::Int, less);
                let b = self.expr(&Ty::Int, less);
                format!("({a} - {b})")
            }
            4 => {
                let a = self.expr(&Ty::Int, less);
                let b = self.expr(&Ty::Int, less);
                format!("({a} % 1009 * ({b} % 997))")
            }
            5 => {
                let a = self.expr(&Ty::Int, less);
                let b = self.expr(&Ty::Int, less);
                format!("({a} / ({b} % 7))")
            }
            6 => {
                let t = self.any_type(1);
                let xs = self.expr(&Ty::list(t), less);
                format!("list::length({xs})")
            }
            7 | 8 => {
                let of = self.actor_type();
                let x = self.expr(&of, less);
                let n = self.expr(&Ty::Int, less);
                if !self.charge(VALUE_BUDGET.saturating_mul(3)) {
                    return n;
                }
                match self.src.below(3) {
                    0 => format!("act::Act::act({x}, {n})"),
                    1 => format!("act::twice({x}, {n})"),
                    _ => format!("act::times({x}, 3, {n})"),
                }
            }
            9 => {
                let t = self.small_type();
                let xs = self.expr(&Ty::list(t.clone()), less);
                let n = self.expr(&Ty::Int, less);
                let f = self.function_value(&[Ty::Int, t], &Ty::Int, less);
                format!("list::fold({xs}, {n}, {f})")
            }
            10 => {
                let tx = self.sender();
                let n = self.src.below(9);
                format!("kit::put({tx}, {n})")
            }
            11 if self.charge(1) => {
                let n = self.expr(&Ty::Int, less);
                format!("kit::slow({n})")
            }
            _ => {
                let a = self.expr(&Ty::Int, less);
                let b = self.expr(&Ty::Int, less);
                format!("(({a} + {b}) % 100_003)")
            }
        }
    }

    fn actor_type(&mut self) -> Ty {
        match self.src.below(6) {
            0 if self.is_generic => Ty::Bound,
            n @ 1..=3 => Ty::Act(n.saturating_sub(1)),
            _ => Ty::Dyn,
        }
    }

    fn bool(&mut self, less: u32, is_leaf: bool) -> String {
        if is_leaf {
            return if self.src.chance(50) { "True" } else { "False" }.to_owned();
        }
        match self.src.below(6) {
            0 => {
                let label = self.name("b");
                let n = self.expr(&Ty::Int, less);
                format!("kit::fails(\"{label}\", {n})")
            }
            1 => {
                let a = self.expr(&Ty::Bool, less);
                let b = self.expr(&Ty::Bool, less);
                format!("({a} && {b})")
            }
            2 => {
                let a = self.expr(&Ty::Bool, less);
                let b = self.expr(&Ty::Bool, less);
                format!("({a} || {b})")
            }
            3 => format!("!{}", self.expr(&Ty::Bool, less)),
            4 => {
                let a = self.expr(&Ty::Float, less);
                let b = self.expr(&Ty::Float, less);
                format!("({a} < {b})")
            }
            _ => {
                let a = self.expr(&Ty::Int, less);
                let b = self.expr(&Ty::Int, less);
                format!("({a} % 3 == {b} % 3)")
            }
        }
    }

    /// A `dyn` value, which needs its type from where it goes.
    fn hidden(&mut self, less: u32) -> String {
        let of = match self.src.below(5) {
            0 if self.is_generic => Ty::Bound,
            n => Ty::Act(n.min(2)),
        };
        let x = self.expr(&of, less);
        if self.src.chance(40) {
            format!("act::hidden({x})")
        } else {
            self.bound(&Ty::Dyn, &x)
        }
    }

    fn record(&mut self, n: usize, less: u32, is_leaf: bool) -> String {
        let fields = self.recs.get(n).cloned().unwrap_or_default();
        if !is_leaf && let Some(base) = self.known(&Ty::Rec(n)) {
            let i = self.src.below(fields.len());
            if let Some(f) = fields.get(i) {
                let e = self.expr(f, less);
                return format!("R{n} {{ ..{base}, k{i}: {e} }}");
            }
        }
        // The fields in the text need not be in the type's order.
        let mut parts: Vec<String> = Vec::new();
        for (i, f) in fields.iter().enumerate() {
            let e = self.expr(f, less);
            let at = self.src.below(parts.len().saturating_add(1));
            parts.insert(at, format!("k{i}: {e}"));
        }
        format!("R{n} {{ {} }}", parts.join(", "))
    }

    fn sum(&mut self, n: usize, less: u32, is_leaf: bool) -> String {
        let Some(item) = self.sums.get(n).cloned() else {
            return String::new();
        };
        if is_leaf {
            return format!("S{n}A");
        }
        match self.src.below(5) {
            0 => format!("S{n}B({})", self.expr(&item, less)),
            1 | 2 => {
                let e = self.expr(&item, less);
                let rest = self.expr(&Ty::Sum(n), less);
                format!("S{n}C({e}, {rest})")
            }
            3 if self.charge(VALUE_BUDGET.saturating_mul(4)) => {
                let s = self.expr(&Ty::Sum(n), less);
                let f = self.function_value(std::slice::from_ref(&item), &item, less);
                format!("map{n}({s}, {f})")
            }
            _ => format!("S{n}A"),
        }
    }

    fn list(&mut self, t: &Ty, less: u32, is_leaf: bool) -> String {
        let ty = Ty::list(t.clone());
        if is_leaf {
            return self.bound(&ty, "[]");
        }
        match self.src.below(8) {
            0 => {
                let e = self.expr(t, less);
                let rest = self.expr(&ty, less);
                format!("[{e}, ..{rest}]")
            }
            1 => {
                let rest = self.expr(&ty, less);
                let e = self.expr(t, less);
                format!("[..{rest}, {e}]")
            }
            2 | 3 if self.charge(VALUE_BUDGET.saturating_mul(4)) => {
                let from = self.small_type();
                let xs = self.expr(&Ty::list(from.clone()), less);
                let f = self.function_value(&[from], t, less);
                if self.src.chance(30) {
                    format!("kit::caught(fn() {{ list::map({xs}, {f}) }}, fn() {{ [] }})")
                } else {
                    format!("list::map({xs}, {f})")
                }
            }
            4 if self.charge(VALUE_BUDGET.saturating_mul(4)) => {
                let xs = self.expr(&ty, less);
                let f = self.function_value(std::slice::from_ref(t), &Ty::Bool, less);
                format!("list::filter({xs}, {f})")
            }
            5 => {
                let xs = self.expr(&ty, less);
                format!("list::reverse({xs})")
            }
            _ => {
                let n = self.src.range(1, 3);
                let items: Vec<String> = (0..n).map(|_| self.expr(t, less)).collect();
                format!("[{}]", items.join(", "))
            }
        }
    }

    fn function_value(&mut self, params: &[Ty], ret: &Ty, less: u32) -> String {
        if params == [Ty::Int] && *ret == Ty::Int && self.src.chance(30) {
            return match self.src.below(3) {
                0 => "kit::slow".to_owned(),
                1 => "kit::quick".to_owned(),
                _ => {
                    let of = self.actor_type();
                    let x = self.expr(&of, less);
                    format!("act::actor({x})")
                }
            };
        }
        let names: Vec<(String, Ty)> = params.iter().map(|p| (self.name("x"), p.clone())).collect();
        let list = joined(names.iter().map(|(n, t)| format!("{n}: {}", t.text())));
        let (cost, budget, mult) = (self.cost, self.budget, self.mult);
        (self.cost, self.budget, self.mult) = (0, VALUE_BUDGET, 1);
        // A wait of the scope's own body is not one of the function's.
        let scopes = std::mem::take(&mut self.scopes);
        let body = self.block(names, ret, less.min(2), 1);
        self.scopes = scopes;
        (self.cost, self.budget, self.mult) = (cost, budget, mult);
        format!("fn({list}) -> {} {{\n{body}\n}}", ret.text())
    }

    /// A `case` that gives `ty`, in a `let`.
    fn chosen(&mut self, ty: &Ty, less: u32) -> String {
        let subject = match self.src.below(7) {
            0 => Ty::Bool,
            1 => Ty::opt(self.any_type(1)),
            2 => Ty::list(self.any_type(1)),
            3 if !self.sums.is_empty() => Ty::Sum(self.src.below(self.sums.len())),
            4 => {
                let a = self.any_type(1);
                let b = self.any_type(1);
                Ty::Pair(Box::new(a), Box::new(b))
            }
            5 if !self.recs.is_empty() => Ty::Rec(self.src.below(self.recs.len())),
            _ => Ty::Int,
        };
        let value = self.expr(&subject, less);
        let on = self.bound(&subject, &value);
        let mut arms = Vec::new();
        let mut arm = |g: &mut Self, pattern: String, vars: Vec<(String, Ty)>| {
            let body = g.block(vars, ty, less, 1);
            arms.push(format!("{pattern} => {{\n{body}\n}}"));
        };
        match &subject {
            Ty::Bool => {
                arm(self, "True".to_owned(), Vec::new());
                arm(self, "False".to_owned(), Vec::new());
            }
            Ty::Opt(t) => {
                let x = self.name("x");
                arm(self, "None".to_owned(), Vec::new());
                arm(self, format!("Some({x})"), vec![(x, (**t).clone())]);
            }
            Ty::List(t) => {
                let (x, y, rest) = (self.name("x"), self.name("x"), self.name("x"));
                let of = |n: &String| (n.clone(), (**t).clone());
                arm(self, "[]".to_owned(), Vec::new());
                if self.src.chance(50) {
                    arm(self, format!("[{x}, {y}]"), vec![of(&x), of(&y)]);
                }
                let vars = vec![of(&x), (rest.clone(), subject.clone())];
                arm(self, format!("[{x}, ..{rest}]"), vars);
            }
            Ty::Sum(n) => {
                let item = self.sums.get(*n).cloned().unwrap_or(Ty::Int);
                let (x, rest) = (self.name("x"), self.name("x"));
                arm(self, format!("S{n}A"), Vec::new());
                arm(self, format!("S{n}B({x})"), vec![(x.clone(), item.clone())]);
                let vars = vec![(x.clone(), item), (rest.clone(), subject.clone())];
                arm(self, format!("S{n}C({x}, {rest})"), vars);
            }
            Ty::Pair(a, b) => {
                let (x, y) = (self.name("x"), self.name("x"));
                let vars = vec![(x.clone(), (**a).clone()), (y.clone(), (**b).clone())];
                arm(self, format!("({x}, {y})"), vars);
            }
            Ty::Rec(n) => {
                let fields = self.recs.get(*n).cloned().unwrap_or_default();
                let vars: Vec<(String, Ty)> =
                    fields.into_iter().map(|f| (self.name("x"), f)).collect();
                let parts = joined(
                    vars.iter()
                        .enumerate()
                        .map(|(i, (name, _))| format!("k{i}: {name}")),
                );
                arm(self, format!("R{n} {{ {parts} }}"), vars);
            }
            _ => {
                let x = self.name("x");
                let n = self.src.below(6);
                arm(self, n.to_string(), Vec::new());
                let guard = format!("{x} when {x} % 2 == {}", self.src.below(2));
                arm(self, guard, vec![(x, Ty::Int)]);
                arm(self, "_".to_owned(), Vec::new());
            }
        }
        self.bound(ty, &format!("case {on} {{\n{}\n}}", arms.join("\n")))
    }

    // Blocks

    /// A block's lines, with `vars` bound and a value of `ret` at the end.
    fn block(&mut self, vars: Vec<(String, Ty)>, ret: &Ty, depth: u32, lines: usize) -> String {
        self.block_with(vars, lines, |g| g.expr(ret, depth))
    }

    fn block_with(
        &mut self,
        vars: Vec<(String, Ty)>,
        lines: usize,
        end: impl FnOnce(&mut Self) -> String,
    ) -> String {
        let mark = self.env.len();
        self.env.extend(vars);
        self.blocks.push(Vec::new());
        for _ in 0..self.src.below(lines.saturating_add(1)) {
            self.line();
        }
        let value = end(self);
        let mut block = self.blocks.pop().unwrap_or_default();
        self.env.truncate(mark);
        block.push(value);
        block.join("\n")
    }

    fn line(&mut self) {
        match self.src.below(16) {
            0 | 1 => self.watch("w"),
            2 => {
                if self.charge(1) {
                    self.push("kit::pause()".to_owned());
                }
            }
            3 => {
                let of = self.any_type(1);
                let e = self.expr(&of, 2);
                self.push(format!("let _u{}: {} = {e}", self.fresh, of.text()));
                self.fresh = self.fresh.saturating_add(1);
            }
            4 => self.local_loop(),
            5 => self.guard_of_panic(),
            6 | 7 if self.charge(5) => self.scope(),
            8 => {
                if let Some(v) = self.known(&Ty::Int)
                    && !v.contains('.')
                {
                    let label = self.name("p");
                    self.push(format!("io::println(\"{label} {{{v}}}\")"));
                }
            }
            9 if self.charge(5) => self.wait_for_nothing(),
            _ => {
                let of = self.any_type(2);
                let e = self.expr(&of, 2);
                let v = self.name("v");
                self.push(format!("let {v}: {} = {e}", of.text()));
                self.env.push((v, of));
            }
        }
    }

    fn watch(&mut self, label: &str) {
        let label = self.name(label);
        self.push(format!("kit::watch(w, \"{label}\")"));
    }

    /// A panic that only some runs meet.
    fn guard_of_panic(&mut self) {
        let n = self.expr(&Ty::Int, 1);
        let text = self.name("no");
        let m = self.src.range(2, 6);
        self.push(format!(
            "case {n} % {m} {{\n1 => panic as \"{text}\"\n_ => Nil\n}}"
        ));
    }

    /// A value from a scope, whose body may panic or run a fiber.
    fn scope(&mut self) {
        let of = self.any_type(1);
        let (scope, result, out) = (self.name("s"), self.name("r"), self.name("v"));
        self.scopes.push(scope.clone());
        let body = self.block_with(Vec::new(), 2, |g| {
            match g.src.below(4) {
                // A fiber that the end of the body cancels, and which holds
                // what it captured until then.
                0 => {
                    let keep = g.any_type(1);
                    let value = g.known(&keep).unwrap_or_else(|| "t0".to_owned());
                    let kept = g.name("k");
                    g.push(format!(
                        "let _f{kept} = fiber::spawn({scope}, fn() {{\nlet {kept} = {value}\n\
                         time::sleep(duration::hours(1))\n{kept}\n}})"
                    ));
                    g.push("kit::pause()".to_owned());
                    let value = g.expr(&of, 1);
                    let last = g.bound(&of, &value);
                    g.push(format!("fiber::cancel({scope})"));
                    last
                }
                // One that the body joins at once.
                1 => {
                    let body = g.block(Vec::new(), &of, 2, 1);
                    let fiber = g.name("f");
                    g.push(format!(
                        "let {fiber} = fiber::spawn({scope}, fn() {{\n{body}\n}})"
                    ));
                    format!("fiber::join({fiber})")
                }
                _ => g.expr(&of, 2),
            }
        });
        self.scopes.pop();
        let (x, p) = (self.name("x"), self.name("p"));
        let other = self.block(Vec::new(), &of, 1, 0);
        self.push(format!(
            "let {result} = fiber::scope(fn({scope}) {{\n{body}\n}})"
        ));
        self.push(format!(
            "let {out}: {} = case {result} {{\nOk({x}) => {x}\nErr({p}) => {{\n\
             io::println(\"{p} \" + fiber::message({p}))\n{other}\n}}\n}}",
            of.text()
        ));
        self.env.push((out, of));
    }

    /// A timeout whose body holds something and never ends by itself. The body
    /// does nothing that can be seen, since on a busy machine the time may be
    /// over before it starts.
    fn wait_for_nothing(&mut self) {
        let of = self.any_type(1);
        let value = self.known(&of).unwrap_or_else(|| "t0".to_owned());
        let (r, x, kept) = (self.name("r"), self.name("x"), self.name("k"));
        self.push(format!(
            "let {r} = fiber::timeout(duration::milliseconds(2), fn() {{\nlet {kept} = {value}\n\
             time::sleep(duration::hours(1))\n{kept}\n}})"
        ));
        self.push(format!(
            "case {r} {{\nOk(_) => io::println(\"{x} ended\")\nErr(_) => io::println(\"{x} late\")\n}}"
        ));
    }

    /// A local function that loops and captures what is around it.
    fn local_loop(&mut self) {
        let of = self.any_type(2);
        let (f, n, acc, v) = (
            self.name("step"),
            self.name("n"),
            self.name("acc"),
            self.name("v"),
        );
        let start = self.expr(&of, 1);
        let steps = self.src.range(1, STEPS);
        let times = u64::try_from(steps).unwrap_or(1);
        let mult = self.mult;
        self.mult = mult.saturating_mul(times);
        let vars = vec![(n.clone(), Ty::Int), (acc.clone(), of.clone())];
        let mark = self.env.len();
        self.env.extend(vars);
        let next = self.block_with(Vec::new(), 1, |g| {
            let e = g.expr(&of, 2);
            format!("{f}({n} - 1, {e})")
        });
        let last = self.block(Vec::new(), &of, 1, 0);
        self.env.truncate(mark);
        self.mult = mult;
        let ty = of.text();
        self.push(format!(
            "fn {f}({n}: Int, {acc}: {ty}) -> {ty} {{\ncase {n} {{\n0 => {{\n{last}\n}}\n_ => {{\n{next}\n}}\n}}\n}}"
        ));
        self.push(format!("let {v}: {ty} = {f}({steps}, {start})"));
        self.env.push((v, of));
    }

    // Functions

    fn shape(&mut self) -> Shape {
        match self.src.below(8) {
            0..=2 => Shape::Loop,
            3 => Shape::Continuation,
            4 => Shape::Cons,
            5 if !self.sums.is_empty() => Shape::Wrap(self.src.below(self.sums.len())),
            _ => Shape::Plain,
        }
    }

    /// One function, or two that call each other.
    fn functions(&mut self) -> Vec<String> {
        self.is_generic = self.src.chance(40);
        let shape = self.shape();
        let mut params: Vec<(String, Ty)> = Vec::new();
        if shape != Shape::Plain {
            params.push((self.name("n"), Ty::Int));
        }
        if self.is_generic {
            let a = self.name("x");
            let f = self.name("f");
            let b = self.name("x");
            params.push((a, Ty::Param));
            params.push((f, Ty::fun(vec![Ty::Param], Ty::Param)));
            params.push((b, Ty::Bound));
        }
        for _ in 0..self.src.range(1, 3) {
            let of = self.any_type(2);
            params.push((self.name("x"), of));
        }
        let ret = match shape {
            Shape::Cons => Ty::list(self.any_type(1)),
            Shape::Wrap(n) => Ty::Sum(n),
            Shape::Plain | Shape::Loop | Shape::Continuation => self.any_type(2),
        };
        if shape == Shape::Continuation {
            params.push((self.name("k"), Ty::fun(vec![ret.clone()], ret.clone())));
        }
        let pair = shape == Shape::Loop && self.src.chance(50);
        let names: Vec<String> = (0..if pair { 2 } else { 1 })
            .map(|_| self.name("f"))
            .collect();
        let mut texts = Vec::new();
        let mut cost = 0;
        for (i, name) in names.iter().enumerate() {
            let next = names
                .get(i.saturating_add(1))
                .or_else(|| names.first())
                .unwrap_or(name);
            self.cost = 0;
            self.budget = CALL_BUDGET;
            self.mult = if shape == Shape::Plain { 1 } else { 5 };
            texts.push(self.function(name, next, shape, &params, &ret));
            cost = self.cost.max(cost);
        }
        let types: Vec<Ty> = params.into_iter().map(|(_, t)| t).collect();
        for name in names {
            self.fns.push(FnDef {
                name,
                params: types.clone(),
                ret: ret.clone(),
                counted: shape != Shape::Plain,
                cost: cost.saturating_add(1),
            });
        }
        self.is_generic = false;
        texts
    }

    fn function(
        &mut self,
        name: &str,
        next: &str,
        shape: Shape,
        params: &[(String, Ty)],
        ret: &Ty,
    ) -> String {
        self.env = vec![("t0".to_owned(), Ty::Sender)];
        self.env.extend(params.iter().cloned());
        let step = |g: &mut Self, changed: Option<(&str, String)>| {
            let first = g.sender();
            let mut args = vec!["w".to_owned(), first];
            for (i, (p, t)) in params.iter().enumerate() {
                args.push(match &changed {
                    _ if i == 0 => format!("{p} - 1"),
                    Some((name, e)) if name == p => e.clone(),
                    _ => g.expr(t, 2),
                });
            }
            format!("{next}({})", args.join(", "))
        };
        let count = params.first().map_or("n", |(n, _)| n.as_str());
        let last = params.last().map_or("k", |(n, _)| n.as_str());
        let body = if shape == Shape::Plain {
            self.block(Vec::new(), ret, 3, 4)
        } else {
            let more = self.block_with(Vec::new(), 2, |g| match shape {
                Shape::Plain | Shape::Loop => step(g, None),
                Shape::Continuation => {
                    let x = g.name("x");
                    let inner = g.block(vec![(x.clone(), ret.clone())], ret, 1, 1);
                    let v = g.name("v");
                    let ty = ret.text();
                    let k = format!(
                        "fn({x}: {ty}) -> {ty} {{\nlet {v}: {ty} = {{\n{inner}\n}}\n{last}({v})\n}}"
                    );
                    step(g, Some((last, k)))
                }
                Shape::Cons => {
                    let item = match ret {
                        Ty::List(t) => g.expr(t, 2),
                        _ => String::new(),
                    };
                    format!("[{item}, ..{}]", step(g, None))
                }
                Shape::Wrap(n) => {
                    let of = g.sums.get(n).cloned().unwrap_or(Ty::Int);
                    let item = g.expr(&of, 2);
                    format!("S{n}C({item}, {})", step(g, None))
                }
            });
            let end = self.block_with(Vec::new(), 1, |g| {
                let e = g.expr(ret, 2);
                if shape == Shape::Continuation {
                    format!("{last}({e})")
                } else {
                    e
                }
            });
            format!("case {count} {{\n0 => {{\n{end}\n}}\n_ => {{\n{more}\n}}\n}}")
        };
        let generics = if self.is_generic {
            "<A, B: act::Act>"
        } else {
            ""
        };
        let declared = joined(params.iter().map(|(n, t)| format!("{n}: {}", t.text())));
        format!(
            "fn {name}{generics}(w: List<channel::Receiver<Int>>, t0: channel::Sender<Int>, {declared}) -> {} {{\n{body}\n}}\n",
            ret.text()
        )
    }

    /// Calls a function with new senders and prints what it gives.
    fn run(&mut self, def: &FnDef) -> (String, String) {
        self.cost = 0;
        self.budget = CALL_BUDGET.saturating_mul(4);
        self.mult = 1;
        self.env = (0..SENDERS)
            .map(|i| (format!("t{i}"), Ty::Sender))
            .collect();
        let a = self.any_type(1);
        let b = match self.src.below(4) {
            0 => Ty::Dyn,
            n => Ty::Act(n.saturating_sub(1)),
        };
        let ret = def.ret.with(&a, &b);
        let body = self.block_with(Vec::new(), 1, |g| {
            let first = g.sender();
            let mut args = vec!["w".to_owned(), first];
            for (i, p) in def.params.iter().enumerate() {
                args.push(if i == 0 && def.counted {
                    g.src.range(1, STEPS).to_string()
                } else {
                    g.expr(&p.with(&a, &b), 2)
                });
            }
            format!("{}({})", def.name, args.join(", "))
        });
        let name = format!("run_{}", def.name);
        let mut out = format!("fn {name}() {{\n");
        for i in 0..SENDERS {
            let _ = writeln!(out, "let (t{i}, rx{i}) = channel::new::<Int>(64)");
        }
        let receivers = joined((0..SENDERS).map(|i| format!("rx{i}")));
        let _ = write!(
            out,
            "let w = [{receivers}]\n\
             let out: Result<{}, fiber::Panic> = fiber::scope(fn(_) {{\n{body}\n}})\n\
             kit::watch(w, \"after {name}\")\n\
             case out {{\n\
             Ok(v) => io::println(\"{{v:?}}\")\n\
             Err(p) => io::println(\"panic \" + fiber::message(p))\n\
             }}\n\
             kit::watch(w, \"end of {name}\")\n}}\n",
            ret.text()
        );
        (name, out)
    }

    fn main_module(&mut self, seed: u64) -> String {
        for _ in 0..self.src.range(1, 2) {
            let fields = (0..self.src.range(1, 4))
                .map(|_| self.any_type(1))
                .collect();
            self.recs.push(fields);
        }
        for _ in 0..self.src.range(1, 2) {
            let item = self.any_type(1);
            self.sums.push(item);
        }
        let mut items = Vec::new();
        for _ in 0..self.src.range(2, 5) {
            items.extend(self.functions());
        }
        let mut calls = Vec::new();
        for def in self.fns.clone() {
            let (name, text) = self.run(&def);
            items.push(text);
            calls.push(format!("{name}()"));
        }
        if self.src.chance(20) {
            calls.push(
                "let (tx, rx) = channel::new::<Int>(1)\n\
                 kit::watch([rx], \"last\")\n\
                 case channel::send_now(tx, 1) {\n\
                 Ok(_) => panic as \"the end\"\n\
                 Err(_) => Nil\n}"
                    .to_owned(),
            );
        }
        let mut text = format!("//! A program about waits and handles (seed {seed}).\n\n{IMPORTS}");
        for (n, fields) in self.recs.iter().enumerate() {
            let fields = joined(
                fields
                    .iter()
                    .enumerate()
                    .map(|(i, t)| format!("k{i}: {}", t.text())),
            );
            let _ = write!(text, "\ntype R{n} {{ {fields} }}\n");
        }
        for (n, item) in self.sums.iter().enumerate() {
            let item = item.text();
            let _ = write!(
                text,
                "\ntype S{n} {{ S{n}A, S{n}B({item}), S{n}C({item}, S{n}) }}\n\
                 \nfn map{n}(s: S{n}, f: fn({item}) -> {item}) -> S{n} {{\ncase s {{\n\
                 S{n}A => S{n}A\nS{n}B(x) => S{n}B(f(x))\n\
                 S{n}C(x, rest) => S{n}C(f(x), map{n}(rest, f))\n}}\n}}\n"
            );
        }
        for item in items {
            text.push('\n');
            text.push_str(&item);
        }
        let _ = write!(text, "\nfn main() {{\n{}\n}}\n", calls.join("\n"));
        text
    }
}

const IMPORTS: &str = "import std::channel
import std::duration
import std::fiber
import std::float
import std::io
import std::list
import std::option
import std::time

import progen::act
import progen::kit
import progen::one
import progen::three
import progen::two
";
