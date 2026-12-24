//! The questions without quantifiers that `cheby verify` asks first
//! (`src/verify/ground.rs`, D-3085): each law that they state is true of
//! concrete lists.
//!
//! A program of random definitions, such as "the rest of `[3, ..xs]`" and "each
//! element of it is less than 5", is evaluated here with random lists. What it
//! gives is asserted with the definitions, so the question has a model, and one
//! stated law that is false of these lists contradicts it. The solver looks for
//! that with its own procedure for sequences, which knows the lists. The other
//! way round, the question alone must prove most of what the program gives.
//!
//! A machine without Z3 skips the tests; `CI` has it.
#![expect(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "test helpers: a failed step fails the test, and the numbers are small"
)]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::Write as _;
use std::process::{Command, Stdio};

use cheby_test_support::z3::real_z3;

#[path = "../src/verify/ground.rs"]
mod ground;
#[path = "../src/verify/smt.rs"]
#[expect(dead_code, reason = "the prover uses the rest")]
mod smt;

use smt::Sexp;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");

/// What the prover writes before its queries, as far as it matters here, and
/// three recursive functions: a sum, an order, and a list from a list.
const PRELUDE: &str = "\
(set-option :smt.random_seed 0)
(set-option :rlimit 10000000)
(set-option :smt.arith.nl.nra false)
(define-fun |small| ((|s| (Seq Int)) (|top| Int)) Bool (forall ((|i| Int)) (=> (and (<= 0 |i|) (< |i| (seq.len |s|))) (let ((|n| (seq.nth |s| |i|))) (<= |n| |top|)))))
(define-fun-rec |sum| ((|s| (Seq Int))) Int (ite (= (seq.len |s|) 0) 0 (let ((|first| (seq.nth |s| 0))) (+ |first| (|sum| (seq.extract |s| 1 (- (seq.len |s|) 1)))))))
(define-fun-rec |sorted| ((|s| (Seq Int))) Bool (ite (>= (seq.len |s|) 2) (let ((|a| (seq.nth |s| 0)) (|b| (seq.nth |s| 1)) (|rest| (seq.extract |s| 2 (- (seq.len |s|) 2)))) (and (<= |a| |b|) (|sorted| (seq.++ (seq.unit |b|) |rest|)))) true))
(define-fun-rec |without| ((|s| (Seq Int)) (|x| Int)) (Seq Int) (ite (= (seq.len |s|) 0) (as seq.empty (Seq Int)) (let ((|rest| (|without| (seq.extract |s| 1 (- (seq.len |s|) 1)) |x|))) (ite (= (seq.nth |s| 0) |x|) |rest| (seq.++ (seq.unit (seq.nth |s| 0)) |rest|)))))
";

/// A generator of numbers that gives the same ones each run.
struct Random(u64);

impl Random {
    /// A number from `low` to `high`.
    fn int(&mut self, low: i64, high: i64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        low + i64::try_from(self.0 % u64::try_from(high - low + 1).unwrap()).unwrap()
    }

    /// One of `items`.
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let last = i64::try_from(items.len()).unwrap() - 1;
        &items[usize::try_from(self.int(0, last)).unwrap()]
    }
}

/// A term of the query with its value.
#[derive(Clone, Debug)]
struct Term<T> {
    text: String,
    value: T,
}

fn term<T>(text: String, value: T) -> Term<T> {
    Term { text, value }
}

/// An integer as SMT-LIB writes it.
fn number(n: i64) -> String {
    smt::int(n.into())
}

/// A list as SMT-LIB writes it.
fn list(values: &[i64]) -> String {
    let units: Vec<String> = values
        .iter()
        .map(|&n| format!("(seq.unit {})", number(n)))
        .collect();
    match units.as_slice() {
        [] => "(as seq.empty (Seq Int))".to_owned(),
        [one] => one.clone(),
        _ => format!("(seq.++ {})", units.join(" ")),
    }
}

/// `(seq.extract s start count)`: nothing when `start` is none of its indexes.
fn part(s: &[i64], start: i64, count: i64) -> Vec<i64> {
    let length = i64::try_from(s.len()).unwrap();
    if start < 0 || start >= length || count <= 0 {
        return Vec::new();
    }
    let end = (start + count).min(length);
    s[usize::try_from(start).unwrap()..usize::try_from(end).unwrap()].to_vec()
}

/// Definitions of constants, each by those before it.
struct Program {
    random: Random,
    /// The lines of the query.
    lines: String,
    lists: Vec<Term<Vec<i64>>>,
    numbers: Vec<Term<i64>>,
    truths: Vec<Term<bool>>,
    count: usize,
}

impl Program {
    fn new(seed: u64) -> Self {
        let mut program = Self {
            random: Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            lines: PRELUDE.to_owned(),
            lists: Vec::new(),
            numbers: Vec::new(),
            truths: Vec::new(),
            count: 0,
        };
        for _ in 0..2 {
            let length = program.random.int(0, 4);
            let values: Vec<i64> = (0..length).map(|_| program.random.int(-2, 5)).collect();
            let name = program.name("(Seq Int)");
            program.lists.push(term(name, values));
        }
        let value = program.random.int(-2, 5);
        let name = program.name("Int");
        program.numbers.push(term(name, value));
        for _ in 0..program.random.int(2, 6) {
            program.define();
        }
        for _ in 0..2 {
            program.call();
        }
        program
    }

    /// Declares a constant.
    fn name(&mut self, sort: &str) -> String {
        let name = format!("|v!{}|", self.count);
        self.count += 1;
        writeln!(self.lines, "(declare-const {name} {sort})").unwrap();
        name
    }

    fn equate(&mut self, name: &str, text: &str) {
        writeln!(self.lines, "(assert (= {name} {text}))").unwrap();
    }

    /// Defines a list, a number or a truth.
    fn define(&mut self) {
        match self.random.int(0, 5) {
            0..=2 => {
                let made = self.list();
                let name = self.name("(Seq Int)");
                self.equate(&name, &made.text);
                self.lists.push(term(name, made.value));
            }
            3 => {
                let made = self.number();
                let name = self.name("Int");
                self.equate(&name, &made.text);
                self.numbers.push(term(name, made.value));
            }
            _ => {
                let made = self.truth();
                let name = self.name("Bool");
                self.equate(&name, &made.text);
                self.truths.push(term(name, made.value));
            }
        }
    }

    /// Defines a constant as what a recursive function gives for a list that is
    /// made from others.
    fn call(&mut self) {
        let Some(made) = self.lists.get(2..).filter(|made| !made.is_empty()) else {
            return;
        };
        let s = self.random.pick(made).clone();
        if self.random.int(0, 1) == 0 {
            let name = self.name("Int");
            self.equate(&name, &format!("(|sum| {})", s.text));
            self.numbers.push(term(name, s.value.iter().sum()));
        } else {
            let name = self.name("Bool");
            self.equate(&name, &format!("(|sorted| {})", s.text));
            self.truths.push(term(name, s.value.is_sorted()));
        }
    }

    fn a_list(&mut self) -> Term<Vec<i64>> {
        self.random.pick(&self.lists).clone()
    }

    fn a_number(&mut self) -> Term<i64> {
        if self.random.int(0, 2) == 0 {
            let n = self.random.int(-2, 5);
            return term(number(n), n);
        }
        self.random.pick(&self.numbers).clone()
    }

    fn a_truth(&mut self) -> Term<bool> {
        if self.truths.is_empty() {
            let (a, b) = (self.a_number(), self.a_number());
            return term(format!("(< {} {})", a.text, b.text), a.value < b.value);
        }
        self.random.pick(&self.truths).clone()
    }

    fn list(&mut self) -> Term<Vec<i64>> {
        let s = self.a_list();
        match self.random.int(0, 10) {
            // The rest of a list, from its second or a later element on.
            0..=2 => {
                let from = self.random.int(0, 3);
                let text = format!("(seq.extract {0} {from} (- (seq.len {0}) {from}))", s.text);
                term(text, part(&s.value, from, i64::MAX / 2))
            }
            // Any part, also one that is none.
            3 => {
                let (start, count) = (self.random.int(-1, 2), self.a_number());
                let from = number(start);
                let text = format!("(seq.extract {} {from} {})", s.text, count.text);
                term(text, part(&s.value, start, count.value))
            }
            4 | 5 => {
                let n = self.a_number();
                let mut value = vec![n.value];
                value.extend(&s.value);
                term(format!("(seq.++ (seq.unit {}) {})", n.text, s.text), value)
            }
            6 => {
                let (n, other) = (self.a_number(), self.a_list());
                let text = format!("(seq.++ {} (seq.unit {}) {})", s.text, n.text, other.text);
                let mut value = s.value;
                value.push(n.value);
                value.extend(other.value);
                term(text, value)
            }
            7..=9 => {
                let (when, other) = (self.a_truth(), self.a_list());
                let text = format!("(ite {} {} {})", when.text, s.text, other.text);
                term(text, if when.value { s.value } else { other.value })
            }
            _ => {
                let n = self.a_number();
                let mut value = s.value;
                value.retain(|&x| x != n.value);
                term(format!("(|without| {} {})", s.text, n.text), value)
            }
        }
    }

    fn number(&mut self) -> Term<i64> {
        let s = self.a_list();
        match self.random.int(0, 3) {
            // An element that is there: what another one is, nothing says.
            0 | 1 if !s.value.is_empty() => {
                let at = self
                    .random
                    .int(0, i64::try_from(s.value.len()).unwrap() - 1);
                let value = s.value[usize::try_from(at).unwrap()];
                term(format!("(seq.nth {} {at})", s.text), value)
            }
            2 => term(format!("(|sum| {})", s.text), s.value.iter().sum()),
            _ => {
                let n = self.random.int(-2, 2);
                let value = i64::try_from(s.value.len()).unwrap() + n;
                term(format!("(+ (seq.len {}) {})", s.text, number(n)), value)
            }
        }
    }

    fn truth(&mut self) -> Term<bool> {
        let (s, n) = (self.a_list(), self.a_number());
        let every = |s: &str, body: &str| {
            format!(
                "(forall ((|i| Int)) (=> (and (<= 0 |i|) (< |i| (seq.len {s}))) \
                 (let ((|n| (seq.nth {s} |i|))) {body})))"
            )
        };
        match self.random.int(0, 6) {
            0 | 1 => term(
                every(&s.text, &format!("(>= |n| {})", n.text)),
                s.value.iter().all(|&x| x >= n.value),
            ),
            // That a list contains a number.
            2 => {
                let none = every(&s.text, &format!("(not (= |n| {}))", n.text));
                term(format!("(not {none})"), s.value.contains(&n.value))
            }
            3 => term(
                format!("(|small| {} {})", s.text, n.text),
                s.value.iter().all(|&x| x <= n.value),
            ),
            // One quantifier in another.
            4 => {
                let other = self.a_list();
                let inner = format!(
                    "(forall ((|j| Int)) (=> (and (<= 0 |j|) (< |j| (seq.len {0}))) \
                     (<= |n| (seq.nth {0} |j|))))",
                    other.text
                );
                let value = s.value.iter().all(|&x| other.value.iter().all(|&y| x <= y));
                term(every(&s.text, &inner), value)
            }
            5 => term(format!("(|sorted| {})", s.text), s.value.is_sorted()),
            _ => {
                let other = self.a_list();
                let text = format!("(= {} {})", s.text, other.text);
                term(text, s.value == other.value)
            }
        }
    }

    /// The query that says what each input is and that `what` is not so.
    fn query(&self, inputs: bool, what: &str) -> String {
        let mut out = self.lines.clone();
        if inputs {
            for input in self.lists.iter().take(2) {
                writeln!(out, "(assert (= {} {}))", input.text, list(&input.value)).unwrap();
            }
            let input = &self.numbers[0];
            writeln!(out, "(assert (= {} {}))", input.text, number(input.value)).unwrap();
        }
        writeln!(out, "(assert (not {what}))\n(check-sat)").unwrap();
        out
    }

    /// Equations of all constants but the inputs with their values.
    fn results(&self) -> Vec<String> {
        let mut out = Vec::new();
        for made in self.lists.iter().skip(2) {
            out.push(format!("(= {} {})", made.text, list(&made.value)));
        }
        for made in self.numbers.iter().skip(1) {
            out.push(format!("(= {} {})", made.text, number(made.value)));
        }
        for made in &self.truths {
            out.push(format!("(= {} {})", made.text, made.value));
        }
        out
    }
}

/// An S-expression without quoted symbols, which none of these queries needs.
fn show(term: &Sexp) -> String {
    match term {
        Sexp::Atom(name) => name.clone(),
        Sexp::Str(value) => smt::string(value),
        Sexp::List(items) => {
            let items: Vec<String> = items.iter().map(show).collect();
            format!("({})", items.join(" "))
        }
    }
}

/// The elements that `term` reads, each as its list and its index.
fn elements(term: &Sexp, out: &mut BTreeSet<(String, String)>) {
    if let Sexp::List(items) = term {
        if let [Sexp::Atom(name), list, index] = items.as_slice()
            && name == "seq.nth"
        {
            out.insert((show(list), show(index)));
        }
        for item in items {
            elements(item, out);
        }
    }
}

/// `question` with the solver's own procedure for sequences, where an element
/// that a list does not have is 777. It may be anything, so a law must allow
/// that, and one that forgot to say where it holds is false then.
fn with_sequences(question: &str) -> String {
    let known = question.replace("(set-option :smt.string_solver empty)\n", "");
    assert_ne!(known, question, "the question names its theory");
    let mut read = BTreeSet::new();
    for line in smt::parse(question) {
        elements(&line, &mut read);
    }
    let mut others = String::new();
    for (list, index) in read {
        writeln!(
            others,
            "(assert (or (and (<= 0 {index}) (< {index} (seq.len {list}))) \
             (= (seq.nth {list} {index}) 777)))"
        )
        .unwrap();
    }
    // It is quick or does not come at all.
    let known = known.replace(
        "(set-option :rlimit 1000000)",
        "(set-option :rlimit 200000)",
    );
    known.replace("(check-sat)", &format!("{others}(check-sat)"))
}

/// What the solver answers.
fn ask(z3: &str, query: &str) -> String {
    let mut child = Command::new(z3)
        .args(["-smt2", "-in", "-T:5"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(query.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Runs `check` on the numbers up to `count`, eight at a time, and adds up
/// what it gives.
fn sum_up(count: u64, check: impl Fn(u64) -> [usize; 3] + Sync) -> [usize; 3] {
    let next = std::sync::atomic::AtomicU64::new(0);
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let mut sum = [0; 3];
                    loop {
                        let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if seed >= count {
                            return sum;
                        }
                        for (sum, one) in sum.iter_mut().zip(check(seed)) {
                            *sum += one;
                        }
                    }
                })
            })
            .collect();
        workers.into_iter().fold([0; 3], |mut sum, worker| {
            for (sum, one) in sum.iter_mut().zip(worker.join().unwrap()) {
                *sum += one;
            }
            sum
        })
    })
}

/// No stated law is false of concrete lists: beside all that a program gives,
/// the question has a model.
// @decisions: D-3085
#[test]
fn stated_laws_hold_of_concrete_lists() {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let [asked, sat, laws] = sum_up(400, |seed| {
        let program = Program::new(seed);
        let mut query = program.query(true, "false");
        let results: String = program
            .results()
            .iter()
            .fold(String::new(), |all, one| all + "(assert " + one + ")\n");
        query = query.replace("(check-sat)", &format!("{results}(check-sat)"));
        let Some(question) = ground::stated(&query) else {
            return [0; 3];
        };
        let given = query.matches("(assert ").count();
        let laws = question.matches("(assert ").count().saturating_sub(given);
        let known = with_sequences(&question);
        let answers = [&question, &known].map(|text| {
            let answer = ask(&z3, text);
            assert!(
                !answer.contains("unsat") && !answer.contains("error"),
                "{seed}: {answer}\n{query}\n{text}"
            );
            answer
        });
        [1, usize::from(answers[1] == "sat"), laws]
    });
    eprintln!("{asked} questions, {sat} with a model, {laws} laws");
    assert!(asked > 300, "{asked} programs have a question");
    assert!(sat * 10 > asked * 7, "{sat} of {asked} are decided");
    assert!(laws > asked * 10, "{laws} laws in {asked} questions");
}

/// The question proves what a program gives, and never what it does not, with
/// the values of the inputs and without them.
// @decisions: D-3085
#[test]
fn only_what_is_so_is_proved() {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let [asked, proved, _] = sum_up(400, |seed| {
        let program = Program::new(seed.wrapping_add(10_000));
        let results = program.results();
        let last = results.last().unwrap();
        let counts = ground::stated(&program.query(true, last)).map_or([0; 3], |question| {
            [1, usize::from(ask(&z3, &question) == "unsat"), 0]
        });
        for inputs in [true, false] {
            let query = program.query(inputs, &format!("(not {last})"));
            if let Some(question) = ground::stated(&query) {
                let answer = ask(&z3, &question);
                assert!(
                    !answer.contains("unsat") && !answer.contains("error"),
                    "{seed}: {answer}\n{query}\n{question}"
                );
            }
        }
        counts
    });
    eprintln!("{proved} of {asked} are proved");
    assert!(proved * 10 > asked * 6, "{proved} of {asked} are proved");
}

/// A part that starts before the first element is empty, and so is the rest of
/// it. The prover writes no such start, and a stated law must hold all the same.
// @decisions: D-3099
#[test]
fn the_rest_of_a_part_that_starts_before_a_list_is_empty() {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    for (start, size) in [(-1, "(+ (seq.len |s|) 1)"), (0, "(seq.len |s|)")] {
        let part = format!("(seq.extract |s| {} {size})", number(start));
        let query = format!(
            "{PRELUDE}(declare-const |s| (Seq Int))\n\
             (assert (and (= (seq.len |s|) 1) (= (seq.nth |s| 0) 4)))\n\
             (assert (= (|sum| (seq.extract {part} 1 (- (seq.len {part}) 1))) 0))\n\
             (check-sat)\n",
        );
        let question = ground::stated(&query).unwrap();
        let answer = ask(&z3, &question);
        assert!(
            !answer.contains("unsat") && !answer.contains("error"),
            "{start}: {answer}\n{question}"
        );
    }
}

/// A query about numbers has no question of its own, and one about lists always
/// has the same.
// @decisions: D-3085
#[test]
fn a_question_is_about_lists_and_always_the_same() {
    let numbers = "(set-option :rlimit 10000000)\n(declare-const |n| Int)\n\
                   (assert (not (<= |n| |n|)))\n(check-sat)\n";
    assert_eq!(ground::stated(numbers), None);
    for seed in 0..50 {
        let query = Program::new(seed).query(false, "false");
        assert_eq!(ground::stated(&query), ground::stated(&query));
    }
}
