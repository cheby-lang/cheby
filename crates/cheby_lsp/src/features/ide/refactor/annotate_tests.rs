//! Tests of `annotate`: where a type is offered, what it writes, and what
//! keeps it from being written (D-2406). Front end only, so they run on
//! Windows too (D-1516).

use cheby_driver::analysis::{TextRange, TextSize};

use super::offers;
use crate::features::ide::actions::{ActionId, FixCx};
use crate::features::ide::habits::tests::case;
use crate::features::ide::refactor::{RefactorCx, candidates, resolve_checked};
use crate::features::ide::rewrite::applied;

/// Each offer at the `|` of `needle`, its title and the line it leaves
/// where the cursor is.
fn offered(cx: &FixCx<'_>, needle: &str) -> Vec<(String, String)> {
    let bar = needle.find('|').expect("a cursor");
    let plain = needle.replace('|', "");
    assert_eq!(cx.text.matches(&plain).count(), 1, "`{plain}` occurs once");
    let at = cx.text.find(&plain).unwrap().checked_add(bar).unwrap();
    let tree = cx.view.tree().unwrap();
    let cursor = TextRange::empty(TextSize::try_from(at).unwrap());
    let found = candidates(tree, cursor);
    offers(&RefactorCx { fix: cx, tree }, &found)
        .into_iter()
        .map(|offer| {
            let id = ActionId::Refactor {
                op: offer.op,
                at: offer.at,
            };
            let edits: Vec<(TextRange, String)> = resolve_checked(cx, cursor, &id)
                .expect("what is offered resolves")
                .edits
                .into_iter()
                .map(|edit| (edit.range, edit.replacement))
                .collect();
            let new = applied(cx.text, &edits).expect("edits inside the text");
            let line = cx.text.get(..at).unwrap().matches('\n').count();
            let line = new.lines().nth(line).unwrap().trim().to_owned();
            (offer.title, line)
        })
        .collect()
}

/// `title` and `line` as [`offered`] gives them.
fn one(title: &str, line: &str) -> Vec<(String, String)> {
    vec![(title.to_owned(), line.to_owned())]
}

const MAIN: &str = "//! Bindings with no written type.

import std::list

type Error {
  Failed
}

fn main() {
  let many = [(1, \"a long enough tuple\", 2.0, True, [1, 2])]
  let failed = Failed
  let nested = [[Some(1)]]
  let tree = list::map([1], fn(n) { n + 1 })
  let typed = fn(n: Int) -> Int { n }
  let stopped = panic
  let _ = (many, failed, nested, tree, typed, stopped)
}
";

/// The places of a closure, the `fn`, its parentheses and its parameter,
/// and a title whose type is cut (D-2180).
#[test]
fn places_and_titles() {
    let case = case("annotate_places", &[("main.cheby", MAIN)]);
    case.with(&[], |cx| {
        assert_eq!(
            offered(cx, "let ma|ny"),
            one(
                "Add the type `List<(Int, String, Float, Bool…`",
                "let many: List<(Int, String, Float, Bool, List<Int>)> = \
                 [(1, \"a long enough tuple\", 2.0, True, [1, 2])]"
            )
        );
        // Its `>>>` is three tokens, which the draft's check reads so.
        assert_eq!(
            offered(cx, "let nes|ted"),
            one(
                "Add the type `List<List<Option<Int>>>`",
                "let nested: List<List<Option<Int>>> = [[Some(1)]]"
            )
        );
        let result = one(
            "Add the result type `Int`",
            "let tree = list::map([1], fn(n) -> Int { n + 1 })",
        );
        assert_eq!(offered(cx, "[1], f|n(n)"), result);
        assert_eq!(offered(cx, "[1], fn(n)| {"), result);
        let both = offered(cx, "[1], fn(|n) {");
        assert_eq!(
            both.first()
                .map(|(title, line)| (title.as_str(), line.as_str())),
            Some((
                "Add the type `Int`",
                "let tree = list::map([1], fn(n: Int) { n + 1 })"
            ))
        );
        assert_eq!(both.get(1..), Some(result.as_slice()));
        // A value, and what is written already.
        for none in ["n + |1", "fn(n|: Int) -> Int", "f|n(n: Int) -> Int"] {
            assert_eq!(offered(cx, none), Vec::new(), "{none}");
        }
    });
}

/// No offer for a type of a module the file does not import, for `Never`,
/// and for a prelude type the module hides (D-1384, D-1678).
#[test]
fn types_the_module_cannot_write() {
    let main = "//! Types from elsewhere.

import app::make

type Float {
  Mine
}

fn main() {
  let circle = make::circle()
  let size = 1.0
  let stopped = panic
  let mine = Mine
  let _ = (circle, size, stopped, mine)
}
";
    let shape = "//! A shape.

pub exposed type Circle {
  Unit
}
";
    let make = "//! Makes shapes.

import app::shape

pub fn circle() -> shape::Circle {
  shape::Unit
}
";
    let case = case(
        "annotate_unwritable",
        &[
            ("main.cheby", main),
            ("make.cheby", make),
            ("shape.cheby", shape),
        ],
    );
    case.with(&[], |cx| {
        for none in ["let circle| =", "let size| =", "let stopped| ="] {
            assert_eq!(offered(cx, none), Vec::new(), "{none}");
        }
        assert_eq!(
            offered(cx, "let mine| ="),
            one("Add the type `Float`", "let mine: Float = Mine")
        );
    });
}
