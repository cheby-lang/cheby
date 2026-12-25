//! Unit tests of the layout of contracts: a function's clauses, an
//! interface function's and a type's invariant, each at a narrow and a
//! wide width, never printed verbatim (D-2343, D-2549, D-2585).

use super::{coverage, format_source};

/// `text` formatted at `width`, checked to be idempotent and to print no
/// node verbatim.
#[track_caller]
fn fmt_at(text: &str, width: usize) -> String {
    let once = format_source(text, width).unwrap();
    let twice = format_source(&once, width).unwrap();
    assert_eq!(once, twice, "not idempotent");
    let c = coverage(text, width).unwrap();
    assert!(
        c.verbatim.is_empty() && c.verbatim_items == 0,
        "verbatim: {:?}, {} item(s)",
        c.verbatim,
        c.verbatim_items
    );
    once
}

/// Checks a whole file formatted at a narrow and a wide width.
#[track_caller]
fn file(src: &str, narrow: (usize, &str), wide: &str) {
    assert_eq!(fmt_at(src, narrow.0), narrow.1, "at {}", narrow.0);
    assert_eq!(fmt_at(src, 100), wide, "at 100");
}

#[test]
fn fmt_contract_clauses_on_lines_of_their_own() {
    let src = "pub fn clamp(value: Int, low: Int, high: Int) -> Int\nrequires low <= high\n      \
               ensures clamped =>   low <= clamped\n{\nvalue\n}\n";
    let wide = "pub fn clamp(value: Int, low: Int, high: Int) -> Int\n  requires low <= high\n  \
                ensures clamped => low <= clamped\n{\n  value\n}\n";
    let narrow = "pub fn clamp(\n  value: Int,\n  low: Int,\n  high: Int,\n) -> Int\n  \
                  requires low <= high\n  ensures clamped => low <= clamped\n{\n  value\n}\n";
    file(src, (40, narrow), wide);
}

#[test]
fn fmt_contract_without_a_body_and_in_a_local_function() {
    let src = "@external(native, \"abs\")\nfn abs(x: Int) -> Int\n        requires x > 0 as \
               \"positive\"\n\nfn main() {\n  fn go(k: Int) -> Int\n  requires k >= 0\n      \
               {\n  k\n  }\n  go(1)\n}\n";
    let out = "@external(native, \"abs\")\nfn abs(x: Int) -> Int\n  requires x > 0 as \
               \"positive\"\n\nfn main() {\n  fn go(k: Int) -> Int\n    requires k >= 0\n  \
               {\n    k\n  }\n  go(1)\n}\n";
    file(src, (40, out), out);
}

#[test]
fn fmt_contract_invariant_and_interface_clauses() {
    let src = "type Limit { Limit(Int) }\ninvariant Limit(seconds) => seconds >= 0\n\n\
               interface Shape {\n  fn area(shape: Self) -> Float\n  ensures a => a >= 0.0\n}\n";
    let wide = "type Limit {\n  Limit(Int),\n}\n  invariant Limit(seconds) => seconds >= 0\n\n\
                interface Shape {\n  fn area(shape: Self) -> Float\n    ensures a => a >= 0.0\n}\n";
    file(src, (60, wide), wide);
}

#[test]
fn fmt_contract_comments_and_blank_lines() {
    // D-2585: comments keep their places, at the clauses' level; a blank
    // line between two clauses stays, and one before the first clause or
    // before the body goes.
    let src = "fn f(x: Int) -> Int // sig\n\n// before first\n  requires x > 0 // first\n\n\n\
               // second\n  ensures r => r > 0\n\n  // body\n\n{\n  x\n}\n";
    let out = "fn f(x: Int) -> Int // sig\n  // before first\n  requires x > 0 // first\n\n  \
               // second\n  ensures r => r > 0\n  // body\n{\n  x\n}\n";
    file(src, (40, out), out);
}

#[test]
fn fmt_contract_long_conditions_break_as_expressions() {
    let src = "fn f(a: Int, b: Int) -> Int\n  requires a >= 0 && b >= 0 && a <= 100 && b <= 100\n  \
               decreases (a, b)\n{\n  a\n}\n";
    let narrow = "fn f(a: Int, b: Int) -> Int\n  requires a >= 0\n    && b >= 0\n    && a <= 100\n    \
                  && b <= 100\n  decreases (a, b)\n{\n  a\n}\n";
    let wide = "fn f(a: Int, b: Int) -> Int\n  requires a >= 0 && b >= 0 && a <= 100 && b <= 100\n  \
                decreases (a, b)\n{\n  a\n}\n";
    file(src, (40, narrow), wide);
}
