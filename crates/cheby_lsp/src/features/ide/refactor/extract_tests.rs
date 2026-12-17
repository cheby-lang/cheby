//! Tests of `extract` (D-2417, D-2418): where an expression may move to a
//! `let`, what a new function takes and gives back, and what neither
//! changes: the order of evaluation (D-498), comments (D-1401), names
//! (D-51) and guaranteed tail calls. Front end only, so they run on
//! Windows too (D-1516).

use super::{TO_FUNCTION, TO_LET};
use crate::features::ide::refactor::testing::{Came, leaves, not_offered, run, titles};
use crate::features::ide::rewrite::DROPS_A_COMMENT;

/// A module with `rest` after the functions the tests call.
fn module(rest: &str) -> String {
    format!(
        "//! Code to extract from.

import std::list

fn add(a: Int, b: Int) -> Int {{
  a + b
}}

fn twice(n: Int) -> Int {{
  n * 2
}}

{rest}"
    )
}

/// [`leaves`] for code of [`module`].
#[track_caller]
fn gives(name: &str, title: &str, marked: &str, after: &str) {
    leaves(name, &module(marked), title, &module(after));
}

/// [`not_offered`] for code of [`module`].
#[track_caller]
fn refused(name: &str, title: &str, marked: &str) {
    not_offered(name, &module(marked), title);
}

/// An argument moves before its statement, named after what it calls.
#[test]
fn let_of_an_argument() {
    gives(
        "extract_let_argument",
        TO_LET,
        "fn f(n: Int) -> Int {
  add(«twice(n)», n)
}
",
        "fn f(n: Int) -> Int {
  let twice_value = twice(n)
  add(twice_value, n)
}
",
    );
}

/// An expression in parentheses loses them, and white space at the ends of
/// a selection does not count.
#[test]
fn let_of_parentheses() {
    gives(
        "extract_let_parens",
        TO_LET,
        "fn f(n: Int) -> Int {
  (« n + 1 ») * 2
}
",
        "fn f(n: Int) -> Int {
  let value = n + 1
  value * 2
}
",
    );
}

/// The body of an arm becomes a block that holds the `let`.
#[test]
fn let_in_an_arm() {
    gives(
        "extract_let_arm",
        TO_LET,
        "fn f(n: Int) -> Int {
  case n {
    0 => 1
    m => add(«twice(m)», 1)
  }
}
",
        "fn f(n: Int) -> Int {
  case n {
    0 => 1
    m => {
      let twice_value = twice(m)
      add(twice_value, 1)
    }
  }
}
",
    );
}

/// A call that runs second stays: the one before it would run after it
/// (D-498).
#[test]
fn let_keeps_the_order() {
    refused(
        "extract_let_order",
        TO_LET,
        "fn f(n: Int) -> Int {
  add(twice(n), «twice(n + 1)»)
}
",
    );
    refused(
        "extract_let_short_circuit",
        TO_LET,
        "fn f(n: Int) -> Bool {
  n > 0 && «twice(n)» > 3
}
",
    );
    refused(
        "extract_let_arm_guard",
        TO_LET,
        "fn f(n: Int) -> Int {
  case n {
    m when «twice(m)» > 3 => 1
    _ => 2
  }
}
",
    );
}

/// Quiet code moves past a call, since nobody can tell when it runs.
#[test]
fn let_of_quiet_code() {
    gives(
        "extract_let_quiet",
        TO_LET,
        "fn f(n: Int) -> (Int, Bool) {
  (twice(n), «n > 3 && n < 9»)
}
",
        "fn f(n: Int) -> (Int, Bool) {
  let value = n > 3 && n < 9
  (twice(n), value)
}
",
    );
}

/// A type that the place gave is written.
#[test]
fn let_with_a_type() {
    gives(
        "extract_let_empty_list",
        TO_LET,
        "fn f() -> Int {
  list::length(list::append([1], «[]»))
}
",
        "fn f() -> Int {
  let value: List<Int> = []
  list::length(list::append([1], value))
}
",
    );
    gives(
        "extract_let_closure",
        TO_LET,
        "fn f(xs: List<Int>) -> List<Int> {
  list::map(xs, «fn(x) { x + 1 }»)
}
",
        "fn f(xs: List<Int>) -> List<Int> {
  let value: fn(Int) -> Int = fn(x) { x + 1 }
  list::map(xs, value)
}
",
    );
    gives(
        "extract_let_byte",
        TO_LET,
        "fn g(b: U8) -> U8 {
  b
}

fn f() -> U8 {
  g(«7»)
}
",
        "fn g(b: U8) -> U8 {
  b
}

fn f() -> U8 {
  let value: U8 = 7
  g(value)
}
",
    );
}

/// What is a name, a whole statement, the value of a `let`, a stage, the
/// condition of an `assert`, or a part of an expression is not offered.
#[test]
fn let_places_not_offered() {
    for (n, body) in [
        "add(«n», 1)",
        "«add(n, 1)»",
        "let x = «add(n, 1)»\n  x",
        "n |> «twice»",
        "n |> «add(_, 1)»",
        "assert «twice(n) > 1»\n  n",
        "add(twice«(n)», 1)",
        "add(«n, 1»)",
        "1 + «todo»",
    ]
    .into_iter()
    .enumerate()
    {
        refused(
            &format!("extract_let_none_{n}"),
            TO_LET,
            &format!("fn f(n: Int) -> Int {{\n  {body}\n}}\n"),
        );
    }
}

/// A call that fills a list in constant stack space keeps its place
/// (spec §5.15.4), with both refactors.
#[test]
fn cons_calls_stay() {
    for (n, title) in [TO_LET, TO_FUNCTION].into_iter().enumerate() {
        refused(
            &format!("extract_cons_{n}"),
            title,
            "fn doubled(xs: List<Int>) -> List<Int> {
  case xs {
    [] => []
    [x, ..rest] => [x * 2, ..«doubled(rest)»]
  }
}
",
        );
    }
}

/// A comment inside the code goes with it; one that would be lost disables
/// the action.
#[test]
fn comments() {
    gives(
        "extract_let_comment",
        TO_LET,
        "fn f(n: Int) -> Int {
  // first
  add(
    // second
    «twice(n)»,
    n, // third
  )
}
",
        "fn f(n: Int) -> Int {
  // first
  let twice_value = twice(n)
  add(
    // second
    twice_value,
    n, // third
  )
}
",
    );
    let marked = module(
        "fn f(n: Int) -> Int {
  add(
    (
      // lost
      «n + 1»
    ),
    n,
  )
}
",
    );
    assert_eq!(
        run("extract_let_comment_lost", &marked, TO_LET),
        Came::Disabled(DROPS_A_COMMENT.to_owned())
    );
}

/// An expression becomes a function of the locals it reads, after the item.
#[test]
fn function_of_an_expression() {
    gives(
        "extract_fn_expression",
        TO_FUNCTION,
        "fn f(n: Int, scale: Float) -> Float {
  let m = twice(n)
  scale + «scale * int_to_float(m, n)»
}

fn int_to_float(_a: Int, _b: Int) -> Float {
  1.0
}
",
        "fn f(n: Int, scale: Float) -> Float {
  let m = twice(n)
  scale + extracted(scale, m, n)
}

fn extracted(scale: Float, m: Int, n: Int) -> Float {
  scale * int_to_float(m, n)
}

fn int_to_float(_a: Int, _b: Int) -> Float {
  1.0
}
",
    );
}

/// Statements in the middle give back the names that the rest reads.
#[test]
fn function_of_statements() {
    gives(
        "extract_fn_one_name",
        TO_FUNCTION,
        "fn f(n: Int) -> Int {
  «let a = twice(n)
  // the sum
  let b = add(a, n)»
  b * 3
}
",
        "fn f(n: Int) -> Int {
  let b = extracted(n)
  b * 3
}

fn extracted(n: Int) -> Int {
  let a = twice(n)
  // the sum
  let b = add(a, n)
  b
}
",
    );
    gives(
        "extract_fn_two_names",
        TO_FUNCTION,
        "fn f(n: Int) -> Int {
  «let a = twice(n)
  let b = add(a, n)»
  a + b
}
",
        "fn f(n: Int) -> Int {
  let (a, b) = extracted(n)
  a + b
}

fn extracted(n: Int) -> (Int, Int) {
  let a = twice(n)
  let b = add(a, n)
  (a, b)
}
",
    );
    gives(
        "extract_fn_no_name",
        TO_FUNCTION,
        "fn f(n: Int) -> Int {
  «assert n > 0
  twice(n)»
  n
}
",
        "fn f(n: Int) -> Int {
  extracted(n)
  n
}

fn extracted(n: Int) {
  assert n > 0
  twice(n)
  Nil
}
",
    );
}

/// Statements up to the end of their block give its value, a `guard` and
/// all; a `guard` in the middle takes the rest with it.
#[test]
fn function_of_the_rest() {
    gives(
        "extract_fn_guard",
        TO_FUNCTION,
        "fn f(n: Int) -> Int {
  let a = twice(n)
  «guard a > 3 else {
    0
  }
  add(a, n)»
}
",
        "fn f(n: Int) -> Int {
  let a = twice(n)
  extracted(a, n)
}

fn extracted(a: Int, n: Int) -> Int {
  guard a > 3 else {
    0
  }
  add(a, n)
}
",
    );
    refused(
        "extract_fn_guard_middle",
        TO_FUNCTION,
        "fn f(n: Int) -> Int {
  «guard n > 3 else { 0 }
  let a = twice(n)»
  a
}
",
    );
}

/// Type parameters come along with their bounds, when a type names them.
#[test]
fn function_with_type_parameters() {
    gives(
        "extract_fn_generic",
        TO_FUNCTION,
        "fn f<T: Show, U>(x: T, _y: U) -> List<String> {
  list::append([], «[\"{x}\"]»)
}
",
        "fn f<T: Show, U>(x: T, _y: U) -> List<String> {
  list::append([], extracted(x))
}

fn extracted<T: Show>(x: T) -> List<String> {
  [\"{x}\"]
}
",
    );
    refused(
        "extract_fn_generic_inside",
        TO_FUNCTION,
        "fn f<T>(_x: T) -> Int {
  1 + «list::length::<T>([])»
}
",
    );
}

/// A `priv` type makes the function `priv` (E0074), and a name taken in the
/// module gets a number.
#[test]
fn function_of_a_private_type() {
    gives(
        "extract_fn_private",
        TO_FUNCTION,
        "priv type P {
  x: Int,
}

fn extracted() -> Int {
  let p = P { x: 1 }
  twice(«p.x + 1»)
}
",
        "priv type P {
  x: Int,
}

fn extracted() -> Int {
  let p = P { x: 1 }
  twice(extracted_2(p))
}

priv fn extracted_2(p: P) -> Int {
  p.x + 1
}
",
    );
}

/// Code that reads a local function, or a literal, is not offered.
#[test]
fn function_places_not_offered() {
    refused(
        "extract_fn_local_fn",
        TO_FUNCTION,
        "fn f(n: Int) -> Int {
  fn step(m: Int) -> Int {
    m + n
  }
  1 + «step(3)»
}
",
    );
    refused(
        "extract_fn_literal",
        TO_FUNCTION,
        "fn f(n: Int) -> Int {
  n + «3»
}
",
    );
}

/// A cursor offers neither, and a constant's initializer has no statement.
#[test]
fn nothing_at_a_cursor() {
    let marked = module("fn f(n: Int) -> Int {\n  add(‸twice(n), 1)\n}\n");
    let found = titles("extract_cursor", &marked);
    assert!(
        !found.iter().any(|t| t == TO_LET || t == TO_FUNCTION),
        "{found:?}"
    );
    refused("extract_const", TO_LET, "const three: Int = «1 + 2» + 3\n");
}

/// A line that starts with `-` goes on only inside a bracket (§2.8), so the
/// moved code gets parentheses, which the formatter keeps or not.
#[test]
fn a_line_break_inside_brackets() {
    let marked = "fn f(a: Int, b: Int) -> Int {\n  twice(\n    «a\n      - b»\n  )\n}\n";
    gives(
        "extract_let_split",
        TO_LET,
        marked,
        "fn f(a: Int, b: Int) -> Int {\n  let value = (a - b)\n  twice(value)\n}\n",
    );
    gives(
        "extract_fn_split",
        TO_FUNCTION,
        marked,
        "fn f(a: Int, b: Int) -> Int {\n  twice(extracted(a, b))\n}\n\nfn extracted(a: Int, b: Int) -> Int {\n  (a - b)\n}\n",
    );
}

/// `==` panics where it reaches a function or a handle (§3.13), so one of a
/// type parameter moves past no `&&`, while one of scalars does.
#[test]
fn equality_that_can_panic() {
    refused(
        "extract_eq_param",
        TO_LET,
        "fn f<T>(check: Bool, a: T, b: T) -> Bool {\n  check && «a == b»\n}\n",
    );
    gives(
        "extract_eq_scalars",
        TO_LET,
        "fn f(check: Bool, a: List<Int>, b: List<Int>) -> Bool {\n  check && «a == b»\n}\n",
        "fn f(check: Bool, a: List<Int>, b: List<Int>) -> Bool {\n  let value = a == b\n  check && value\n}\n",
    );
}
