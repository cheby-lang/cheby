//! Tests of `inline` (D-2419): the uses that take the value, the
//! parentheses they need, and the cases where somebody could tell.
//! Front end only, so they run on Windows too (D-1516).

use super::title;
use crate::features::ide::refactor::testing::{Came, leaves, not_offered, run};
use crate::features::ide::rewrite::DROPS_A_COMMENT;

/// A module with `rest` after the items the tests use.
fn module(rest: &str) -> String {
    format!(
        "//! Code to inline in.

type Point {{
  x: Int,
  y: Int,
}}

fn add(a: Int, b: Int) -> Int {{
  a + b
}}

fn twice(n: Int) -> Int {{
  n * 2
}}

{rest}"
    )
}

/// The module after "Inline `v`" at the mark.
#[track_caller]
fn gives(name: &str, marked: &str, after: &str) {
    leaves(name, &module(marked), &title("v"), &module(after));
}

/// "Inline `v`" is not offered at the mark.
#[track_caller]
fn refused(name: &str, marked: &str) {
    not_offered(name, &module(marked), &title("v"));
}

/// A call moves to its one use in the next statement, from the `let` and
/// from the use.
#[test]
fn one_use_in_the_next_statement() {
    for (n, marked) in [
        "fn f(n: Int) -> Int {\n  let ‸v = twice(n)\n  add(v, 1)\n}\n",
        "fn f(n: Int) -> Int {\n  let v = twice(n)\n  add(‸v, 1)\n}\n",
    ]
    .into_iter()
    .enumerate()
    {
        gives(
            &format!("inline_one_{n}"),
            marked,
            "fn f(n: Int) -> Int {\n  add(twice(n), 1)\n}\n",
        );
    }
}

/// A call stays when code between it and the use could be seen to run, or
/// when the use may not run, or run twice (D-498).
#[test]
fn order_is_kept() {
    for (n, body) in [
        "let ‸v = twice(n)\n  let w = twice(1)\n  add(v, w)",
        "let ‸v = twice(n)\n  add(twice(1), v)",
        "let ‸v = twice(n)\n  case n {\n    0 => v\n    _ => 1\n  }",
        "let ‸v = twice(n)\n  let g = fn() { v }\n  g()",
        "let ‸v = twice(n)\n  add(v, v)",
    ]
    .into_iter()
    .enumerate()
    {
        refused(
            &format!("inline_order_{n}"),
            &format!("fn f(n: Int) -> Int {{\n  {body}\n}}\n"),
        );
    }
}

/// A short quiet value is written at every use.
#[test]
fn several_uses() {
    gives(
        "inline_several",
        "fn f(p: Point) -> Int {
  let ‸v = p.x
  let w = twice(1)
  add(v, w) + v
}
",
        "fn f(p: Point) -> Int {
  let w = twice(1)
  add(p.x, w) + p.x
}
",
    );
}

/// The value gets parentheses where an operator around it binds tighter.
#[test]
fn parentheses() {
    gives(
        "inline_parens",
        "fn f(n: Int) -> Int {
  let ‸v = n + 1
  v * 2
}
",
        "fn f(n: Int) -> Int {
  (n + 1) * 2
}
",
    );
    gives(
        "inline_no_parens",
        "fn f(n: Int) -> Int {
  let ‸v = n * 2
  v + 1
}
",
        "fn f(n: Int) -> Int {
  n * 2 + 1
}
",
    );
}

/// A punned field keeps its name, and an interpolation takes a name and
/// its fields only.
#[test]
fn puns_and_interpolations() {
    let field = module("fn f() -> Point {\n  let ‸x = 1 + 2\n  Point { x, y: 2 }\n}\n");
    leaves(
        "inline_pun",
        &field,
        &title("x"),
        &module("fn f() -> Point {\n  Point { x: 1 + 2, y: 2 }\n}\n"),
    );
    gives(
        "inline_interpolation",
        "fn f(p: Point) -> String {\n  let ‸v = p.x\n  \"{v}, {v:?}\"\n}\n",
        "fn f(p: Point) -> String {\n  \"{p.x}, {p.x:?}\"\n}\n",
    );
    refused(
        "inline_interpolation_call",
        "fn f(n: Int) -> String {\n  let ‸v = twice(n)\n  \"{v}\"\n}\n",
    );
}

/// A value that got its type from its uses, one whose own names are taken
/// where it would go (D-51), an unused one, and a stage that would change
/// the call are not offered.
#[test]
fn not_offered_for() {
    for (n, body) in [
        "let ‸v = fn(a) { a + n }\n  v(1)",
        "let ‸v = fn(w: Int) { w + n }\n  let w = 2\n  v(w)",
        "let ‸v = twice(n)\n  n",
        "let ‸v = fn(a: Int) { a }\n  n |> v",
        "let (‸v, _) = (n, 1)\n  v",
    ]
    .into_iter()
    .enumerate()
    {
        refused(
            &format!("inline_none_{n}"),
            &format!("fn f(n: Int) -> Int {{\n  {body}\n}}\n"),
        );
    }
}

/// The written type of a `let` may be what types the parameter of a local
/// function, so there the `let` stays. Elsewhere it says nothing new.
#[test]
fn a_written_type() {
    refused(
        "inline_typed_inferred",
        "fn f(ps: List<Point>) -> Int {
  fn step(rest, sum) {
    case rest {
      [] => sum
      [first, ..tail] => {
        let ‸v: Point = first
        step(tail, sum + v.x)
      }
    }
  }
  step(ps, 0)
}
",
    );
    gives(
        "inline_typed",
        "fn f(p: Point) -> Int {
  let q = p
  let ‸v: Int = q.x
  add(v, 1)
}
",
        "fn f(p: Point) -> Int {
  let q = p
  add(q.x, 1)
}
",
    );
}

/// A fourth level of calls is not written (D-1954).
#[test]
fn nested_calls() {
    refused(
        "inline_nested",
        "fn f(n: Int) -> Int {\n  let ‸v = twice(n)\n  twice(twice(twice(v)))\n}\n",
    );
}

/// Comments around the `let` stay, and one inside it disables the action.
#[test]
fn comments() {
    gives(
        "inline_comment",
        "fn f(n: Int) -> Int {
  // before
  let ‸v = twice(n) // why
  // after
  add(v, 1)
}
",
        "fn f(n: Int) -> Int {
  // before
  // why
  // after
  add(twice(n), 1)
}
",
    );
    assert_eq!(
        run(
            "inline_comment_lost",
            &module("fn f(n: Int) -> Int {\n  let ‸v = // lost\n    twice(n)\n  add(v, 1)\n}\n"),
            &title("v"),
        ),
        Came::Disabled(DROPS_A_COMMENT.to_owned())
    );
}

/// A value that only its parentheses hold together keeps them (§2.8).
#[test]
fn a_value_split_over_lines() {
    gives(
        "inline_split",
        "fn f(a: Int, b: Int) -> Int {\n  let ‸v = (a\n    - b)\n  v\n}\n",
        "fn f(a: Int, b: Int) -> Int {\n  (a - b)\n}\n",
    );
}

/// `==` of a type parameter may panic, so it does not move into an arm.
#[test]
fn equality_that_can_panic() {
    refused(
        "inline_eq_param",
        "fn f<T>(check: Bool, a: T, b: T) -> Bool {\n  let ‸v = a == b\n  check && v\n}\n",
    );
}
