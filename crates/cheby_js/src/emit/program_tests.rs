//! Programs from source through the emitter and the link, run by node.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::foreign::Files;
use crate::link::{Entry, Maps, link};
use crate::record::Record;
use crate::test_support::build;
use crate::values::{Code, Values};

/// What the module `app` with `source` becomes, and what it prints.
fn program(source: &str) -> (String, String) {
    program_of(source, true)
}

/// [`program`] with every function of the modules it loads unless
/// `only_reached`, as the standard library's records hold them: a type's own
/// equality is in no call.
fn program_of(source: &str, only_reached: bool) -> (String, String) {
    let built = build(&[("", source)], false, only_reached);
    let mut values = Values::new("app");
    for (name, value) in &built.consts {
        let mut code = Code::default();
        code.push(value);
        values.add(name, code);
    }
    let values = values.finish();
    let records: Vec<&Record> = built.records.iter().chain([&values]).collect();
    let entry = Entry::Main {
        item: &built.main,
        program: "app",
    };
    let linked = link(&records, &entry, false).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let embedded = |place: &str| std::fs::read_to_string(repo.join(place)).ok();
    let mut hand_written = Files::new(&embedded);
    let targets = linked.load(&mut hand_written).unwrap();
    let dir = scratch();
    let write = |place: &str, text: &str| {
        let path = dir.join(place);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let mut own = String::new();
    for file in linked.directory(&targets, Maps::None, &|_| None).unwrap() {
        write(&file.path, &file.text);
        if file.path == "app/main.cheby.mjs" {
            own = file.text;
        }
    }
    for (place, _) in hand_written.iter() {
        if let Some(text) = hand_written.output(place) {
            write(place, &text);
        }
    }
    let out = Command::new("node")
        .arg(dir.join("main.mjs"))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{error}\n{own}");
    std::fs::remove_dir_all(&dir).unwrap();
    (own, String::from_utf8(out.stdout).unwrap())
}

fn scratch() -> PathBuf {
    let thread = std::thread::current();
    let name = thread.name().unwrap().replace("::", "-");
    let dir = std::env::temp_dir().join(format!("cheby-js-program-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The code of the function `name` of the module `app` in `text`.
fn function<'t>(text: &'t str, name: &str) -> &'t str {
    let at = text
        .find(&format!("function app${name}("))
        .or_else(|| text.find(&format!("function* app${name}$s(")))
        .unwrap_or_else(|| panic!("no {name} in {text}"));
    let rest = text.get(at..).unwrap();
    let (code, _) = rest.split_once("\n}\n").unwrap();
    text.get(at..at.saturating_add(code.len()).saturating_add(2))
        .unwrap()
}

/// A type without handles, in a program that has some.
const TREE: &str = r#"
import std::channel
import std::int
import std::io

type Tree {
  Leaf,
  Node(Tree, Int, Tree),
}

fn insert(tree: Tree, key: Int) -> Tree {
  case tree {
    Leaf => Node(Leaf, key, Leaf)
    Node(left, k, right) =>
      case {
        key < k => Node(insert(left, key), k, right)
        _ => Node(left, k, insert(right, key))
      }
  }
}

fn size(tree: Tree) -> Int {
  case tree {
    Leaf => 0
    Node(left, _, right) => size(left) + 1 + size(right)
  }
}

fn label(n: Int) -> String {
  let hex = int::show(n * 16)
  "size {n}, times 16 {hex}"
}

fn apply(f: fn(Int) -> Int, n: Int) -> Int {
  f(f(n))
}

fn main() {
  let (tx, rx) = channel::new::<Int>(1)
  let tree = insert(insert(insert(Leaf, 2), 1), 3)
  let twice = apply(fn(n) { n * 2 }, size(tree))
  let _ = channel::send(tx, twice)
  let got = channel::receive(rx)
  let shown = label(size(tree))
  io::println("{shown} {got:?}")
}
"#;

#[test]
fn what_has_no_handle_is_not_counted() {
    let (text, out) = program(TREE);
    assert_eq!(out, "size 3, times 16 48 Ok(12)\n");
    // The channel is counted.
    assert!(text.contains("$drop(rx)"), "{text}");
    for name in ["insert", "size", "label"] {
        let code = function(&text, name);
        for count in ["$dup", "$drop", "$f", ".h = 1", "try"] {
            assert!(!code.contains(count), "{count} in {code}");
        }
    }
    // A function value may have captured one, and a number is none.
    let apply = function(&text, "apply");
    assert_eq!(apply.matches("$drop(").count(), 1, "{apply}");
    let main = function(&text, "main");
    assert!(main.contains("(n) => {") && !main.contains("$fc"), "{main}");
}

/// Values that hold a handle, in an object, a function value and an object
/// that a call modulo cons fills later.
const HELD: &str = r#"
import std::channel
import std::fiber
import std::io

type Job {
  Job { name: String, reply: channel::Sender<Int> },
}

type Chain {
  End,
  Link(channel::Sender<Int>, Chain),
}

fn job(name: String, reply: channel::Sender<Int>) -> Job {
  Job { name: name, reply: reply }
}

fn sender(reply: channel::Sender<Int>) -> fn(Int) -> Nil {
  fn(n) {
    let _ = channel::send(reply, n)
    Nil
  }
}

fn chain(tx: channel::Sender<Int>, n: Int) -> Chain {
  case n {
    0 => End
    _ => Link(tx, chain(tx, n - 1))
  }
}

fn length(links: Chain) -> Int {
  case links {
    End => 0
    Link(_, rest) => 1 + length(rest)
  }
}

fn risky(work: Job, n: Int) -> Int {
  let reply = sender(work.reply)
  reply(n)
  let Job { name, .. } = work
  case n {
    3 => panic as "{name} fails"
    _ => n
  }
}

fn main() {
  let (tx, rx) = channel::new::<Int>(8)
  let outcome = {
    use _ <- fiber::scope()
    let first = risky(job("one", tx), 1)
    let links = length(chain(tx, 3))
    first + links + risky(job("two", tx), 3)
  }
  case outcome {
    Ok(_) => io::println("no panic")
    Err(failure) => io::println(fiber::message(failure))
  }
  let a = channel::receive(rx)
  let b = channel::receive(rx)
  // Every sender is gone, or this would wait for ever.
  let c = channel::receive(rx)
  io::println("{a:?} {b:?} {c:?}")
}
"#;

#[test]
fn what_may_hold_a_handle_is_flagged_and_released() {
    let (text, out) = program(HELD);
    assert_eq!(out, "two fails\nOk(1) Ok(3) Err(Nil)\n");
    // Only the part that may hold one is looked at.
    assert_eq!(
        function(&text, "job"),
        "function app$job(name, reply) {\n  return $f1(new app$Job(name, reply), reply);\n}"
    );
    assert!(function(&text, "sender").contains("$fc("), "{text}");
    assert!(function(&text, "chain").contains(".h = 1;"), "{text}");
}

/// Functions that wait, and functions that only read, write and compute.
const WAITS: &str = r#"
import std::channel
import std::file
import std::io
import std::result

fn square(n: Int) -> Int {
  n * n
}

fn received(rx: channel::Receiver<Int>) -> Int {
  result::unwrap_or(channel::receive(rx), 0)
}

fn total(rx: channel::Receiver<Int>) -> Int {
  received(rx) + square(3)
}

fn kept(path: String) -> Bool {
  let _ = io::write_file(path, "kept")
  let _ = file::list_dir(path)
  io::print("")
  io::eprint("")
  let _ = file::write(file::stdout(), "")
  case io::read_file(path) {
    Ok(_) => True
    Err(_) => False
  }
}

fn typed() -> String {
  case io::read_line() {
    Ok(Some(line)) => line
    _ => ""
  }
}

fn typed_file() -> String {
  case file::read_line(file::stdin()) {
    Ok(Some(line)) => line
    _ => ""
  }
}

fn main() {
  let (tx, rx) = channel::new::<Int>(1)
  let _ = channel::send(tx, 4)
  let sum = total(rx)
  let refused = !kept("")
  let ended = typed() == typed_file()
  io::println("{sum} {refused} {ended}")
}
"#;

/// D-014: a function that reaches a suspension point is a generator, however
/// many calls away, and any other is a plain function. D-2273 and D-2326: files
/// and output are no suspension points, and a read of standard input is one,
/// through `std::io` as through the handle that `file::stdin` gives.
// @decisions: D-014, D-2273, D-2326
#[test]
fn only_what_reaches_a_wait_is_a_generator() {
    let (text, out) = program_of(WAITS, false);
    assert_eq!(out, "13 True True\n");
    for name in ["received", "total", "typed", "typed_file", "main"] {
        assert!(text.contains(&format!("function* app${name}$s(")), "{text}");
        assert!(!text.contains(&format!("function app${name}(")), "{text}");
    }
    for name in ["square", "kept"] {
        assert!(text.contains(&format!("function app${name}(")), "{text}");
        assert!(!text.contains(&format!("app${name}$s")), "{text}");
    }
}

/// A list built by a call modulo cons, whose loop writes the hole of the node
/// before.
const MODULO_CONS: &str = r#"
import std::io

type Chain {
  End,
  Link(Int, Chain),
}

fn count_down(n: Int) -> Chain {
  case n {
    0 => End
    _ => Link(n, count_down(n - 1))
  }
}

fn sum(links: Chain, total: Int) -> Int {
  case links {
    End => total
    Link(n, rest) => sum(rest, total + n)
  }
}

fn main() {
  let total = sum(count_down(200_000), 0)
  io::println("{total}")
}
"#;

/// D-2312: the clone of a call modulo cons is a loop in its function, and no
/// function of its own. A chain of 200,000 links is deeper than the host's
/// stack.
// @decisions: D-2312
#[test]
fn a_call_modulo_cons_is_a_loop_in_its_function() {
    let (text, out) = program(MODULO_CONS);
    assert_eq!(out, "20000100000\n");
    let code = function(&text, "count_down");
    assert_eq!(text.matches("count_down").count(), 2, "{text}");
    assert_eq!(code.matches("for (;;)").count(), 1, "{code}");
}

const JOINS: &str = r#"
import std::io

fn kind(n: Int, flag: Bool) -> String {
  let size = case n {
    0 => "none"
    1 => "one"
    _ when flag => "many"
    _ => "some"
  }
  let shown = case flag {
    True => size
    False => "not {size}"
  }
  let again = case n > 1 && flag {
    True => shown
    False => "{shown}, {size}"
  }
  "{again} of {size}"
}

fn search(n: Int, limit: Int, found: Int) -> Int {
  let next = case n % 3 {
    0 => found + 1
    1 when n > 5 => found + 10
    _ => found
  }
  case n < limit {
    True => search(n + 1, limit, next)
    False => next
  }
}

fn main() {
  io::println(kind(0, True))
  io::println(kind(1, False))
  io::println(kind(2, True))
  io::println(kind(2, False))
  let n = search(0, 10, 0)
  io::println("{n}")
}
"#;

#[test]
fn the_variable_of_a_join_is_declared_before_the_branches() {
    let (_, out) = program(JOINS);
    let expected = "none, none of none\nnot one, one of one\nmany of many\n\
                    not some, some of some\n24\n";
    assert_eq!(out, expected);
}

const LISTS: &str = r#"
import std::io

fn sum(xs: List<Int>, total: Int) -> Int {
  case xs {
    [] => total
    [x, ..rest] => sum(rest, total + x)
  }
}

fn pairs(xs: List<Int>, total: Int) -> Int {
  case xs {
    [a, b, ..rest] => pairs(rest, total + a * b)
    [a] => total + a
    [] => total
  }
}

fn drop_small(xs: List<Int>) -> List<Int> {
  case xs {
    [x, ..rest] when x < 3 => drop_small(rest)
    _ => xs
  }
}

fn dot(xs: List<Int>, ys: List<Int>, total: Int) -> Int {
  case xs, ys {
    [x, ..more], [y, ..others] => dot(more, others, total + x * y)
    _, _ => total
  }
}

fn tails(xs: List<Int>, found: List<fn() -> Int>) -> List<fn() -> Int> {
  case xs {
    [] => found
    [_, ..rest] => tails(rest, [fn() { sum(xs, 0) }, ..found])
  }
}

fn digits(fs: List<fn() -> Int>, n: Int) -> Int {
  case fs {
    [] => n
    [f, ..rest] => digits(rest, n * 10 + f())
  }
}

fn main() {
  let xs = [1, 2, 3, 4, 5]
  let a = sum(xs, 0)
  let b = pairs(xs, 0)
  let c = drop_small(xs)
  let d = dot(xs, c, 0)
  let e = digits(tails([1, 2, 3], []), 0)
  io::println("{a} {b} {c:?} {d} {e}")
}
"#;

#[test]
fn a_loop_over_a_list_moves_an_index() {
    let (text, out) = program(LISTS);
    assert_eq!(out, "15 19 [3, 4, 5] 26 356\n");
    for name in ["sum", "pairs", "dot"] {
        let code = function(&text, name);
        assert!(!code.contains("$listSlice"), "{code}");
    }
    // The rest is made only where the loop ends.
    let code = function(&text, "drop_small");
    assert!(!code.contains("xs = "), "{code}");
    assert_eq!(
        code.matches("$listSlice").count(),
        code.matches("return $listSlice(xs, i, xs.n);").count(),
        "{code}"
    );
    // A function value keeps the list of its round.
    assert!(function(&text, "tails").contains("$listSlice"), "{text}");
}

const VALUES: &str = r#"
import std::io

type Shape {
  Circle { name: String, radius: Int },
  Rect { width: Int, height: Int, name: String },
}

interface Any

fn small(n: I8) -> String {
  case n {
    -128 => "min"
    -1 => "minus one"
    127 => "max"
    _ => "other"
  }
}

fn word(text: String) -> Int {
  case text {
    "a" => 1
    "b" | "c" => 2
    _ => 0
  }
}

fn real(x: Float) -> String {
  case {
    x == 0.0 => "zero"
    x == 1.5 => "one and a half"
    _ => "other"
  }
}

fn name(shape: Shape) -> String {
  shape.name
}

fn same(a: dyn Any, b: dyn Any) -> Bool {
  a == b
}

fn main() {
  io::println(small(-128))
  io::println(small(-1))
  io::println(small(127))
  io::println(small(3))
  let words = (word("a"), word("c"), word("d"))
  io::println("{words:?}")
  io::println(real(0.0))
  io::println(real(1.5))
  io::println(real(2.0))
  let circle = name(Circle { name: "circle", radius: 1 })
  let rect = name(Rect { width: 1, height: 2, name: "rect" })
  io::println("{circle} {rect}")
  let (a, b, c, d, e, f, g, h, i) = (1, 2, 3, 4, 5, 6, 7, 8, "nine")
  let sum = a + b + c + d + e + f + g + h
  io::println("{sum} {i}")
  let shown: dyn Show = 7
  let equal = (same(1, 1), same(1, "1"), same(shown, 7), same([1], [1]))
  io::println("{equal:?}")
}
"#;

#[test]
fn values_of_every_kind_are_matched_and_compared() {
    let (_, out) = program(VALUES);
    let expected = "min\nminus one\nmax\nother\n(1, 2, 0)\n\
                    zero\none and a half\nother\n\
                    circle rect\n36 nine\n(True, False, True, True)\n";
    assert_eq!(out, expected);
}

#[test]
fn the_text_of_a_program_is_the_same_each_time() {
    assert_eq!(program(HELD).0, program(HELD).0);
}

const TURNS: &str = r#"
import std::channel
import std::int
import std::io

fn jobs(tx: channel::Sender<Int>, n: Int, made: List<fn() -> Nil>) -> List<fn() -> Nil> {
  case n {
    0 => made
    _ => {
      let job = fn() {
        let _ = channel::send(tx, n)
        Nil
      }
      case int::show(100 / n) {
        "0" => made
        _ => jobs(tx, n - 1, [job, ..made])
      }
    }
  }
}

fn run(all: List<fn() -> Nil>) {
  case all {
    [] => Nil
    [job, ..rest] => {
      job()
      run(rest)
    }
  }
}

fn digits(rx: channel::Receiver<Int>, n: Int) -> Int {
  case channel::receive(rx) {
    Ok(digit) => digits(rx, n * 10 + digit)
    Err(_) => n
  }
}

fn main() {
  let (tx, rx) = channel::new::<Int>(4)
  run(jobs(tx, 3, []))
  let n = digits(rx, 0)
  io::println("{n}")
}
"#;

/// A function value that is made in a loop releases itself when it is
/// called, not that of a later turn, also when the function that makes it
/// releases it as it unwinds. So the channel closes here after the last job.
#[test]
fn a_function_value_made_in_a_loop_releases_itself() {
    let (text, out) = program(TURNS);
    let code = function(&text, "jobs");
    assert!(code.contains("catch"), "{code}");
    assert_eq!(out, "123\n", "{code}");
}

const OUT_OF_RANGE: &str = r#"
import std::fiber
import std::float
import std::int
import std::io

fn report(f: fn() -> Result<Int, Nil>) {
  case fiber::scope(fn(_) { f() }) {
    Ok(_) => io::println("no panic")
    Err(failure) => io::println(fiber::show(failure))
  }
}

fn main() {
  report(fn() { int::parse("9007199254740992") })
  report(fn() { float::round(1.0e16) })
  report(fn() {
    int::checked_add(int::max_safe, 1)
  })
  report(fn() { int::parse("9007199254740991") })
}
"#;

/// A kernel that panics only here, where an `Int` is smaller (D-037), says
/// where it was called, as an operator does.
#[test]
fn a_kernel_out_of_range_panics_at_its_call() {
    let (_, out) = program(OUT_OF_RANGE);
    let places: Vec<&str> = out
        .lines()
        .filter(|l| !l.is_empty() && !l.contains("integer overflow"))
        .map(|l| l.split_once("main.cheby:").map_or(l, |(_, place)| place))
        .collect();
    assert_eq!(places, ["15:17:", "16:17:", "18:5:", "no panic"], "{out}");
}
