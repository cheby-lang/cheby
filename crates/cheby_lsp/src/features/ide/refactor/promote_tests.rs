//! Tests of `promote` (D-2420): the parameters that the locals a local
//! function reads become, its calls, its name and its place. Front end
//! only, so they run on Windows too (D-1516).

use super::title;
use crate::features::ide::refactor::testing::{leaves, not_offered};

/// A module with `rest` after its imports.
fn module(rest: &str) -> String {
    format!("//! Local functions to move.\n\nimport std::list\n\n{rest}")
}

/// The module after the local function `step` moves.
#[track_caller]
fn gives(name: &str, marked: &str, after: &str) {
    leaves(name, &module(marked), &title("step"), &module(after));
}

/// Moving `step` is not offered at the mark.
#[track_caller]
fn refused(name: &str, marked: &str) {
    not_offered(name, &module(marked), &title("step"));
}

/// A loop that reads nothing around it moves as it is, with its comment.
#[test]
fn without_captures() {
    gives(
        "promote_plain",
        "fn total(xs: List<Int>) -> Int {
  let start = 0

  // Adds them up.
  fn ‸step(rest: List<Int>, sum: Int) -> Int {
    case rest {
      [] => sum
      [x, ..tail] => step(tail, sum + x)
    }
  }

  step(xs, start)
}

fn after() -> Int {
  1
}
",
        "fn total(xs: List<Int>) -> Int {
  let start = 0

  step(xs, start)
}

// Adds them up.
fn step(rest: List<Int>, sum: Int) -> Int {
  case rest {
    [] => sum
    [x, ..tail] => step(tail, sum + x)
  }
}

fn after() -> Int {
  1
}
",
    );
}

/// The locals it reads come first, at every call, in a pipe and in its own
/// recursion too, with the types the checker found.
#[test]
fn with_captures() {
    gives(
        "promote_captures",
        "fn total(xs: List<Int>, scale: Int) -> Int {
  let base = 1
  fn ‸step(rest, sum) {
    case rest {
      [] => sum + base
      [x, ..tail] => step(tail, sum + x * scale)
    }
  }
  xs
  |> step(_, 0)
}
",
        "fn total(xs: List<Int>, scale: Int) -> Int {
  let base = 1
  xs
  |> step(base, scale, _, 0)
}

fn step(base: Int, scale: Int, rest: List<Int>, sum: Int) -> Int {
  case rest {
    [] => sum + base
    [x, ..tail] => step(base, scale, tail, sum + x * scale)
  }
}
",
    );
    gives(
        "promote_captures_bare",
        "fn f(n: Int) -> Int {
  fn ‸step(m: Int) -> Int {
    m + n
  }
  1
  |> step
}
",
        "fn f(n: Int) -> Int {
  1
  |> step(n, _)
}

fn step(n: Int, m: Int) -> Int {
  m + n
}
",
    );
}

/// As a value it can move only when it reads nothing around it.
#[test]
fn as_a_value() {
    gives(
        "promote_value",
        "fn f(xs: List<Int>) -> List<Int> {
  fn ‸step(m: Int) -> Int {
    m + 1
  }
  list::map(xs, step)
}
",
        "fn f(xs: List<Int>) -> List<Int> {
  list::map(xs, step)
}

fn step(m: Int) -> Int {
  m + 1
}
",
    );
    refused(
        "promote_value_captures",
        "fn f(xs: List<Int>, n: Int) -> List<Int> {
  fn ‸step(m: Int) -> Int {
    m + n
  }
  list::map(xs, step)
}
",
    );
}

/// A name that another local has gets the item's name before it (D-51),
/// and type parameters come along.
#[test]
fn name_and_type_parameters() {
    gives(
        "promote_renamed",
        "fn f<T: Show>(x: T) -> String {
  fn ‸step(n: Int) -> String {
    case n {
      0 => \"{x}\"
      _ => step(n - 1)
    }
  }
  step(3)
}

fn g() -> Int {
  let step = 1
  step
}
",
        "fn f<T: Show>(x: T) -> String {
  f_step(x, 3)
}

fn f_step<T: Show>(x: T, n: Int) -> String {
  case n {
    0 => \"{x}\"
    _ => f_step(x, n - 1)
  }
}

fn g() -> Int {
  let step = 1
  step
}
",
    );
}

/// A pattern as a parameter, another local function it calls, and no call
/// of it are not offered.
#[test]
fn not_offered_for() {
    refused(
        "promote_pattern",
        "fn f() -> Int {
  fn ‸step((a, b): (Int, Int)) -> Int {
    a + b
  }
  step((1, 2))
}
",
    );
    refused(
        "promote_other_local",
        "fn f() -> Int {
  fn other(a: Int) -> Int {
    a
  }
  fn ‸step(a: Int) -> Int {
    other(a)
  }
  step(1)
}
",
    );
}
