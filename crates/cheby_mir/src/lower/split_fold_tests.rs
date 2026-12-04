//! `list::fold` over `string::split` (`split_fold.rs`): the parts are
//! taken one at a time, no list is built and no kernel splits.

use crate::test_support::{lower_source, lower_source_release};

const SOURCE: &str = "import std::io
import std::list
import std::string

fn count(total: Int, word: String) -> Int {
  total + string::length(word)
}

fn lengths(text: String) -> Int {
  text
  |> string::split(_, \" \")
  |> list::fold(_, 0, count)
}

fn longest(text: String, at_least: Int) -> Int {
  list::fold(string::split(text, \",\"), at_least, fn(best, part) {
    case string::length(part) > best {
      True => string::length(part)
      False => best
    }
  })
}

fn listed(xs: List<String>) -> Int {
  list::fold(xs, 0, count)
}

fn parts(text: String) -> List<String> {
  string::split(text, \";\")
}

fn main() {
  let n = lengths(\"a bb ccc\")
  let m = longest(\"x,yyy,zz\", 1)
  let p = parts(\"a;b\")
  let q = listed(p)
  io::println(\"{n} {m} {p:?} {q}\")
}
";

/// A pipeline into `list::fold` over `string::split` is the loop of the
/// module documentation: `split_next` and `split_part` once each, the
/// entry check, one direct call of the known function, and neither the
/// kernel nor `list::fold`.
#[test]
fn a_fold_over_a_split_takes_the_parts_one_at_a_time() {
    let lowered = lower_source(&[("", SOURCE)]);
    let body = lowered.function("app", "app::lengths");
    for step in [
        "call_runtime split_next(",
        "call_runtime split_part(",
        "call_runtime loop_check()",
        "call app::count(",
    ] {
        assert_eq!(body.matches(step).count(), 1, "{step}:\n{body}");
    }
    assert!(!body.contains("cheby_string_split"), "{body}");
    assert!(!body.contains("std::list::fold"), "{body}");
}

/// A closure is called through the uniform convention, with the
/// accumulator the last call returned.
#[test]
fn a_closure_is_called_through_the_uniform_convention() {
    let lowered = lower_source(&[("", SOURCE)]);
    let body = lowered.function("app", "app::longest");
    assert!(body.contains("call_runtime split_next("), "{body}");
    assert_eq!(body.matches("call _").count(), 1, "{body}");
    assert!(!body.contains("std::list::fold"), "{body}");
}

/// A split whose list is used as a list keeps the kernel.
#[test]
fn a_split_on_its_own_is_the_kernel() {
    let lowered = lower_source(&[("", SOURCE)]);
    let body = lowered.function("app", "app::parts");
    assert!(body.contains("cheby_string_split"), "{body}");
    assert!(!body.contains("split_next"), "{body}");
}

/// In release the loop stays, with its direct call, and no list is built.
#[test]
fn release_keeps_the_loop() {
    let lowered = lower_source_release(&[("", SOURCE)], false);
    let body = lowered.function("app", "app::lengths");
    assert!(body.contains("call_runtime split_part("), "{body}");
    assert!(!body.contains("call _"), "{body}");
    assert!(!body.contains("cheby_string_split"), "{body}");
    assert!(!body.contains("std::list::fold"), "{body}");
}

/// A fold over a list that is not a direct split is `list::fold`.
#[test]
fn a_fold_over_another_list_is_list_fold() {
    let lowered = lower_source(&[("", SOURCE)]);
    let body = lowered.function("app", "app::listed");
    assert!(body.contains("std::list::fold"), "{body}");
    assert!(!body.contains("split_next"), "{body}");
}
